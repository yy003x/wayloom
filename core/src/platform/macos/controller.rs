use super::{
    macos as os, manager,
    release::{self, NetworkRelease},
    service,
    storage::{self, Record, private_write},
    tun,
};
use crate::{Profile, Snapshot, desktop, edit::PanelEdit, imports, proxy};
use crate::service_file::ProfileFiles;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

pub struct Controller {
    pub dir: PathBuf,
    pub(super) state_dir: PathBuf,
    pub(super) profile_path: PathBuf,
    pub(super) profile_issue: Option<String>,
    pub(super) on_tun_released: Option<fn()>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum NetworkSwitch {
    Tun,
    SystemProxy,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum Change {
    Action { op: String, edit: Option<String> },
    StartWithTun,
    Panel(String),
    Network(NetworkSwitch, Option<bool>),
    Import(imports::ImportRequest),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApplyMode {
    Apply,
    EnableTun,
    Refresh,
    Start,
    Restart,
}

impl Change {
    // 切换由独立会话完成。关闭终端只中断调用者等待，安装、验收及恢复仍由同一个锁持有者执行。
    pub(crate) fn submit(&self) -> Result<String> {
        self.submit_worker(false)
    }
    pub fn stream_tun_close() -> Result<()> {
        Self::Network(NetworkSwitch::Tun, Some(false)).submit_worker(true)?;
        Ok(())
    }
    fn submit_worker(&self, stream: bool) -> Result<String> {
        let mut request = crate::layout::tempfile()?;
        serde_json::to_writer(&mut request, self)?;
        request.rewind()?;
        let mut child = Command::new(std::env::current_exe()?);
        child.arg("service-change").stdin(request);
        if stream {
            child.arg("--progress").stdout(Stdio::inherit());
        }
        // 桌面宿主拥有命令进程组，可主动中止工作进程。终端关闭仍沿用独立会话。
        if std::env::var_os("WAYLOOM_DESKTOP_MANAGED").is_none() {
            unsafe {
                child.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let result = child.output()?;
        if !result.status.success() {
            return Err(desktop::Failure::from_stderr(&result.stderr));
        }
        Ok(String::from_utf8(result.stdout)?.trim_end().into())
    }
}

impl Controller {
    pub(super) fn protect_config_transaction() -> Result<()> {
        // 调用者已持有配置锁。候选文件发布前离开宿主可强杀的进程组，
        // 验收或回滚完成后才释放锁；独立的停止命令随后取得同一把锁。
        if std::env::var_os("WAYLOOM_DESKTOP_MANAGED").is_some()
            && unsafe { libc::getpgrp() != libc::getpid() && libc::setpgid(0, 0) != 0 }
        {
            return Err(std::io::Error::last_os_error()).context("保护配置事务失败");
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn in_directory(dir: &Path) -> Self {
        Self {
            dir: dir.into(),
            state_dir: dir.into(),
            profile_path: dir.join("profile.json"),
            profile_issue: None,
            on_tun_released: None,
        }
    }
    pub fn open() -> Result<Self> {
        storage::open(&crate::layout::home()?)
    }
    fn control_file(&self) -> std::io::Result<File> {
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path("control.lock"))
    }
    pub(crate) fn lock(&self) -> Result<File> {
        let f = self.control_file()?;
        f.lock()?;
        self.recover_records()?;
        Ok(f)
    }
    pub(crate) fn path(&self, n: &str) -> PathBuf {
        match n {
            "runtime.json" | "token" | "applied.json" | "control.lock" | "stop-network.json" => {
                self.state_dir.join(n)
            }
            _ => self.dir.join(n),
        }
    }
    pub(crate) fn require_profile(&self) -> Result<()> {
        if let Some(issue) = &self.profile_issue {
            bail!("{issue}");
        }
        Ok(())
    }
    pub(crate) fn personal_text(&self) -> Result<String> {
        self.require_profile()?;
        let path = self.profile_location();
        fs::read_to_string(path).with_context(|| format!("无法读取配置文件 {}", path.display()))
    }
    pub fn profile_location(&self) -> &Path {
        &self.profile_path
    }
    pub fn profile(&self) -> Result<Profile> {
        Ok(serde_json::from_str(&self.profile_text()?)?)
    }
    pub(crate) fn with_saved_profile<T>(
        &self,
        previous: &ProfileFiles,
        profile: Option<&Profile>,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let Some(profile) = profile else {
            return work();
        };
        self.require_profile()?;
        let candidate = self.files_for(profile, previous)?;
        if &candidate == previous {
            self.replace_files(previous, &candidate)?;
            return work();
        }
        Self::protect_config_transaction()?;
        self.replace_files(previous, &candidate)?;
        match work() {
            Ok(value) => Ok(value),
            // 服务已接纳候选配置，后续打开时会补齐尚未发布的生效记录。
            Err(e) if e.is::<storage::Accepted>() => Err(e),
            Err(e) => {
                self.replace_files(&candidate, previous)
                    .with_context(|| format!("操作失败（{e:#}），还原配置文件也失败"))?;
                Err(e)
            }
        }
    }
    pub(crate) fn unresolved_snapshot(&self, p: Profile) -> Result<Snapshot> {
        Ok(Snapshot {
            profile: p,
            passwords: BTreeMap::new(),
            password_revisions: BTreeMap::new(),
            secret: fs::read_to_string(self.path("token"))?,
        })
    }
    pub(crate) fn snapshot(&self, mut p: Profile) -> Result<Snapshot> {
        Self::overlay_corp(&mut p, &self.corp_path())?;
        self.guard_company_probe(&mut p)?;
        p.validate()?;
        self.unresolved_snapshot(p)
    }
    pub(crate) fn last(&self) -> Result<Option<Snapshot>> {
        match fs::read(self.path("applied.json")) {
            Ok(s) => Ok(Some(self.load_applied(&s)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn mixed_runtime_matches(&self, active: &Snapshot) -> Result<bool> {
        match fs::read(self.path("runtime.json")) {
            Ok(bytes) => Ok(serde_json::from_slice::<Value>(&bytes).ok().as_ref()
                == Some(&active.render_in(&self.state_dir)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    pub(crate) fn check_snapshot(&self, s: &Snapshot) -> Result<()> {
        os::input(
            Command::new(os::kernel()?).args(["check", "-c", "/dev/stdin"]),
            &serde_json::to_vec(&s.render_in(&self.dir)?)?,
        )?;
        Ok(())
    }
    pub fn check(&self) -> Result<()> {
        self.check_snapshot(&self.snapshot(self.profile()?)?)
    }
    /// 只校验候选配置，不写入 profile.json，也不更改正在运行的服务。
    pub fn validate(&self, text: &str) -> Result<()> {
        let profile: Profile = serde_json::from_str(&self.resolve_service_file(text.to_owned())?)?;
        self.check_snapshot(&self.snapshot(profile)?)
    }
    pub(crate) fn api(&self, s: &Snapshot, endpoint: &str) -> Result<Value> {
        if s.profile.tun {
            return service::tun_api(manager::TunManager::active()?, endpoint);
        }
        service::api(&os::mixed_job()?, s.profile.api_port, &s.secret, endpoint)
    }
    pub fn connections(&self) -> Result<Value> {
        ensure!(self.is_enabled()?, "服务已停止");
        self.api(&self.last()?.context("尚未应用配置")?, "connections")
    }
    fn stop_record(&self) -> Result<Option<NetworkRelease>> {
        match fs::read(self.path("stop-network.json")) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    // 命令行更新后台时也会持锁等待授权。轮询只尝试一次，初始化和读取记录共用这把锁。
    pub fn poll_status() -> Result<Option<Value>> {
        let mut ctl = storage::prepare(&crate::layout::home()?)?;
        let lock = ctl.control_file()?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        ctl.recover_records()?;
        storage::initialize_locked(&mut ctl)?;
        ctl.status_with_lock(lock).map(Some)
    }
    pub fn status(&self) -> Result<Value> {
        self.status_with_lock(self.lock()?)
    }
    fn status_with_lock(&self, lock: File) -> Result<Value> {
        let (active, tracked, record) = (self.last()?, self.is_enabled()?, self.stop_record()?);
        drop(lock);
        let api = active
            .as_ref()
            .filter(|_| tracked)
            .and_then(|s| self.api(s, "version").ok())
            .filter(|v| v["version"].is_string());
        let p = active
            .map(|s| {
                if s.profile.service_groups.is_some() {
                    s.profile.with_services().map(|p| p.into_owned())
                } else {
                    Ok(s.profile)
                }
            })
            .transpose()?;
        let live_routes = if let Some(record) = &record {
            record.remaining_routes()
        } else {
            tun::loaded().and_then(|loaded| {
                if loaded {
                    release::owned_routes()
                } else {
                    Ok(Vec::new())
                }
            })
        };
        let live_tun = live_routes.as_ref().map(|routes| {
            if record.is_some() {
                !routes.is_empty()
            } else {
                release::route_families(routes).0
            }
        });
        let tun_ipv6 = live_routes
            .as_ref()
            .ok()
            .filter(|r| !r.is_empty())
            .map(|r| release::route_families(r).1);
        let mut can_resume_tun = false;
        let mut needs_helper_update = false;
        let cleanup_detail = if let Some(record) = &record {
            match record.pending() {
                Ok(None) if !tracked && record.refresh_dns => {
                    Some(match manager::tun_support() {
                        Ok(support @ (manager::TunSupport::Current | manager::TunSupport::CleanupOnly)) => {
                            can_resume_tun = support == manager::TunSupport::Current;
                            "等待刷新系统 DNS 缓存".into()
                        }
                        Ok(manager::TunSupport::Unsupported) => {
                            needs_helper_update = true;
                            "请更新 TUN 后台后重试清理或恢复 TUN".into()
                        }
                        Err(e) => {
                            needs_helper_update = true;
                            format!("无法连接 TUN 后台（{e:#}），请修复后台后重试")
                        }
                    })
                }
                Ok(reason) => reason,
                Err(e) => Some(format!("无法确认网络是否释放：{e:#}")),
            }
        } else if !tracked && live_tun.as_ref().is_ok_and(|on| *on) {
            Some("代理已退出，仍检测到本项目地址的 TUN 路由".into())
        } else if !tracked && let Err(e) = &live_tun {
            Some(format!("无法确认 TUN 路由是否释放：{e:#}"))
        } else {
            None
        };
        let proxy = p
            .as_ref()
            .map(|p| release::effective_proxy(p.mixed_port))
            .transpose();
        let dns_error = (tracked && record.is_none() && live_tun.as_ref().is_ok_and(|on| *on))
            .then(super::dns::check_default)
            .and_then(Result::err);
        let state = if (record.is_some() && tracked) || cleanup_detail.is_some() {
            "cleanup_required"
        } else if dns_error.is_some() {
            "unhealthy"
        } else if api.is_some() && matches!(live_tun, Ok(false)) && matches!(proxy, Ok(Some(false)))
        {
            "local_only"
        } else if api.is_some() {
            "running"
        } else if tracked {
            "unhealthy"
        } else {
            "stopped"
        };
        let corplink_nodes: Vec<_> = p
            .iter()
            .flat_map(|p| &p.nodes)
            .filter(|n| n.is_corplink())
            .map(|n| n.tag.as_str())
            .collect();
        Ok(
            json!({"state":state,"ready":api.is_some() && dns_error.is_none(),"tun":live_tun.as_ref().ok(),"tun_ipv6":tun_ipv6,
           "tun_error":live_tun.err().map(|e| format!("{e:#}")).or_else(|| dns_error.map(|e| format!("{e:#}"))),
           "cleanup_detail":cleanup_detail,"can_resume_tun":can_resume_tun,
           "needs_helper_update":needs_helper_update,
           "system_proxy":proxy.as_ref().ok().map(|v| v.unwrap_or(false)),
           "system_proxy_error":proxy.err().map(|e| format!("{e:#}")),
           "mixed_port":p.as_ref().map(|v|v.mixed_port),"version":api.and_then(|v|v.get("version").cloned()),
           "tun_checks":p.as_ref().map(|v|&v.tun_checks),
           "dns_upstream":p.as_ref().map(Profile::dns_upstream),"mode":p.as_ref().map(|p|p.mode),
           "corplink_nodes":corplink_nodes,
           "profile":self.profile_location()}),
        )
    }
    pub fn logs(&self) -> Result<String> {
        let last_tun = match fs::read(self.path("last-start-mode")) {
            Ok(mode) => mode == b"tun",
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.last()?.is_some_and(|s| s.profile.tun)
            }
            Err(e) => return Err(e.into()),
        };
        if last_tun {
            return tun::logs();
        }
        let path = self.path("service.log");
        if !path.exists() {
            return Ok("暂无服务日志".into());
        }
        let mut f = File::open(path)?;
        let n = f.metadata()?.len();
        f.seek(SeekFrom::Start(n.saturating_sub(32768)))?;
        let mut b = Vec::new();
        f.read_to_end(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into())
    }
    fn start_snapshot(&self, s: &Snapshot, switching: bool) -> Result<()> {
        private_write(
            &self.path("last-start-mode"),
            if s.profile.tun { b"tun" } else { b"mixed" },
        )?;
        os::guard_network(s.profile.tun, s.profile.system_proxy)?;
        os::check_ports(&[s.profile.api_port, s.profile.mixed_port], switching)?;
        let runtime = if s.profile.tun {
            None
        } else {
            Some(s.render_in(&self.state_dir)?)
        };
        let timeout = runtime
            .as_ref()
            .map_or(Duration::from_secs(7), mixed_ready_timeout);
        proxy::start(timeout, |step| {
            match step {
                proxy::Step::Launch if s.profile.tun => {
                    desktop::operation_phase("正在启动 TUN 并配置路由")?;
                    tun::start(s)?;
                    desktop::operation_phase("等待 TUN 内核就绪")?;
                }
                proxy::Step::Launch => {
                    desktop::operation_phase("正在启动本地代理并等待内核就绪")?;
                    private_write(
                        &self.path("runtime.json"),
                        &serde_json::to_vec(runtime.as_ref().context("缺少本地内核运行配置")?)?,
                    )?;
                    if let Err(error) = os::start_mixed(&self.state_dir, &self.dir) {
                        if !os::loaded()? {
                            fs::remove_file(self.path("runtime.json"))?;
                        }
                        return Err(error);
                    }
                }
                proxy::Step::Probe => {
                    let version = self.api(s, "version").unwrap_or(Value::Null);
                    if !s.profile.tun && s.profile.system_proxy && version["version"].is_string() {
                        match os::system_proxy(s.profile.mixed_port)? {
                            os::SystemProxy::Inactive => return Ok(Value::Null),
                            os::SystemProxy::Other => {
                                bail!("已有其他 macOS 系统代理，请先关闭后再启用本项目系统代理")
                            }
                            os::SystemProxy::Active => {}
                        }
                    }
                    return Ok(version);
                }
                proxy::Step::Activate if s.profile.tun => self.sync_tun_proxy(&s.profile)?,
                proxy::Step::Activate => {}
                proxy::Step::Rollback if s.profile.tun => {
                    self.stop_service(false)?;
                }
                proxy::Step::Rollback => self.stop_mixed()?,
            }
            Ok(Value::Null)
        })
    }
    fn stop_snapshot(&self, s: Option<&Snapshot>) -> Result<()> {
        self.release_listener_proxy(s)?;
        if s.is_some_and(|s| s.profile.tun) || tun::registered()? {
            tun::stop()?;
        }
        self.stop_mixed()
    }
    fn stop_mixed(&self) -> Result<()> {
        os::stop_mixed()?;
        let runtime = self.path("runtime.json");
        if runtime.try_exists()? {
            fs::remove_file(runtime)?;
        }
        Ok(())
    }
    fn sync_tun_proxy(&self, p: &Profile) -> Result<()> {
        manager::set_system_proxy(p.system_proxy)
    }

    fn release_listener_proxy(&self, active: Option<&Snapshot>) -> Result<()> {
        if tun::registered()? {
            manager::set_system_proxy(false)?;
        }
        self.release_mixed_proxy(active)
    }

    fn release_mixed_proxy(&self, active: Option<&Snapshot>) -> Result<()> {
        if let Some(s) = active
            && self.is_enabled()?
        {
            let port = s.profile.mixed_port;
            if !s.profile.tun && s.profile.system_proxy && os::loaded()? {
                let runtime: Value =
                    serde_json::from_reader(File::open(self.path("runtime.json"))?)?;
                if runtime["inbounds"].as_array().is_some_and(|list| {
                    list.iter().any(|i| {
                        i["type"] == "mixed"
                            && i["listen"] == "127.0.0.1"
                            && i["listen_port"] == port
                            && i["set_system_proxy"] == true
                    })
                }) {
                    NetworkRelease::capture(false, Some(port), false)?.release_proxy()?;
                }
            }
            release::ensure_proxy_detached(port)?;
        }
        Ok(())
    }

    fn replace_tun(
        &self,
        previous: &Snapshot,
        next: &Snapshot,
        reuse: bool,
        mode: ApplyMode,
    ) -> Result<()> {
        if reuse {
            return self.sync_reused_tun(&next.profile, mode);
        }
        manager::prepare_tun()?;
        let port_changed = previous.profile.mixed_port != next.profile.mixed_port;
        if port_changed {
            self.release_listener_proxy(Some(previous))?;
        }
        if let Err(err) = manager::replace_with_proxy(next) {
            if previous.profile.system_proxy || !port_changed {
                self.sync_tun_proxy(&previous.profile)
                    .with_context(|| format!("切换 TUN 失败（{err:#}），恢复原系统代理也失败"))?;
            }
            return Err(err);
        }
        Ok(())
    }
    fn sync_reused_tun(&self, profile: &Profile, mode: ApplyMode) -> Result<()> {
        // 显式启用要重试换网；仅切换系统代理时可复用已有路由。
        if mode == ApplyMode::EnableTun || manager::network_state()?.is_none_or(|s| !s.tun) {
            tun::refresh_network()?;
        }
        self.sync_tun_proxy(profile)
    }
    pub(crate) fn is_enabled(&self) -> Result<bool> {
        Ok(self.path("enabled").exists() || os::loaded()? || tun::registered()?)
    }
    pub fn check_tun(&self) -> Result<()> {
        let mut p = self.profile()?;
        p.tun = true;
        let new = self.snapshot(p)?;
        self.check_snapshot(&new)?;
        self.guard_transition(&new, self.last()?.as_ref())
    }
    fn guard_transition(&self, new: &Snapshot, old: Option<&Snapshot>) -> Result<()> {
        let active = old.filter(|prev| self.api(prev, "version").is_ok());
        os::guard_network(
            new.profile.tun && !active.is_some_and(|p| p.profile.tun),
            new.profile.system_proxy && !active.is_some_and(|p| p.profile.system_proxy),
        )
    }
    pub fn action(&self, op: &str, edit: Option<&str>) -> Result<String> {
        Change::Action {
            op: op.into(),
            edit: edit.map(str::to_owned),
        }
        .submit()
    }
    pub fn start_with_tun(&self) -> Result<String> {
        Change::StartWithTun.submit()
    }
    pub fn run_change(&self, change: Change) -> Result<String> {
        desktop::operation_phase("等待配置锁")?;
        let _lock = self.lock()?;
        desktop::operation_phase("正在检查服务配置")?;
        match change {
            Change::Action { op, edit } => self.apply_action(&op, edit.as_deref()),
            Change::StartWithTun => {
                let files = self.stored_files()?;
                let mut profile = files.profile()?;
                profile.tun = true;
                let mode = if self.is_enabled()? {
                    ApplyMode::EnableTun
                } else {
                    ApplyMode::Start
                };
                self.apply_profile(&files, profile, mode, true)
            }
            Change::Panel(text) => {
                let edit: PanelEdit = serde_json::from_str(&text)?;
                if let PanelEdit::SaveCorpRules(change) = edit {
                    return self.save_corp_rules(change);
                }
                let files = self.stored_files()?;
                // launchd 的注册状态跨 HOME 共享，其他配置目录不能通过规则更新接管现有代理。
                if matches!(edit, PanelEdit::UpdateRules(_) | PanelEdit::SaveSystemRules { .. } | PanelEdit::ImportSystemRules(_))
                    && self.is_enabled()? && self.last()?.is_none()
                {
                    bail!("当前目录没有运行中代理的生效记录，无法应用规则");
                }
                let profile = edit.merge_files(self, &files, false)?;
                if profile.tun
                    && self.is_enabled()?
                    && !tun::registered()?
                    && self.stop_record()?.is_none()
                {
                    manager::install_for_app()?;
                }
                self.apply_profile(&files, profile, ApplyMode::Apply, true)
            }
            Change::Network(switch, enabled) => self.apply_network(switch, enabled),
            Change::Import(request) => self.apply_import_locked(request),
        }
    }

    pub fn with_tun_release_observer(mut self, observer: fn()) -> Self {
        self.on_tun_released = Some(observer);
        self
    }
    fn apply_action(&self, op: &str, edit: Option<&str>) -> Result<String> {
        match op {
            "force-stop" => return self.stop_service_pending(true, manager::needs_queued_stop()?),
            "stop" => return self.stop_service(true),
            "panel-sync-helper" | "panel-install-helper" => {
                return self.sync_installed_helper(op == "panel-install-helper");
            }
            "panel-tun-on" => {
                manager::install_for_app()?;
                return self.apply_network(NetworkSwitch::Tun, Some(true));
            }
            _ => {}
        }
        self.require_profile()?;
        let files = self.stored_files()?;
        let p: Profile = if let Some(text) = edit {
            PanelEdit::Replace {
                base: files.resolve(&files.personal)?,
                text: text.into(),
            }
            .merge_files(self, &files, op == "apply")?
        } else {
            files.profile()?
        };
        let mode = match op {
            "start" => ApplyMode::Start,
            "panel-start" | "panel-restart" => {
                // 原启动项仍在磁盘时 is_enabled 也为真，不能据此认定 TUN 已启动。
                if p.tun && (!tun::loaded()? || self.stop_record()?.is_some()) {
                    manager::install_for_app()?;
                }
                if op == "panel-restart" {
                    ApplyMode::Restart
                } else {
                    ApplyMode::Start
                }
            }
            "apply" => ApplyMode::Apply,
            _ => bail!("未知操作"),
        };
        self.apply_profile(&files, p, mode, edit.is_some())
    }

    fn sync_installed_helper(&self, install_missing: bool) -> Result<String> {
        if install_missing {
            manager::install()?;
        } else if !manager::update_if_installed()? {
            return Ok("首次开启 TUN 时将安装服务".into());
        }
        // 在配置锁内核对实时状态。同步 App 时不能开启已停止的 TUN 或写入启动偏好。
        if self.stop_record()?.is_none() && tun::loaded()? && !tun::current_build()? {
            tun::refresh_network()?;
            ensure!(
                tun::current_build()?,
                "运行中的 TUN 尚未同步，请在「设置」重试"
            );
        }
        Ok("TUN 服务已就绪".into())
    }

    fn stop_service(&self, clear_enabled: bool) -> Result<String> {
        self.stop_service_pending(clear_enabled, false)
    }

    fn stop_service_pending(&self, clear_enabled: bool, queued: bool) -> Result<String> {
        let record_path = self.path("stop-network.json");
        let saved = self.stop_record()?;
        let retry = saved.is_some();
        let active = self.last()?;
        if !queued {
            self.release_listener_proxy(active.as_ref())?;
        }
        let record = match saved {
            Some(record) => record,
            None => {
                let loaded_tun = tun::loaded()?;
                let record =
                    NetworkRelease::capture(loaded_tun, None, queued || loaded_tun || tun::registered()?)?;
                // 先保存本次接管的范围，App 退出或命令中断后仍能继续清理。
                private_write(&record_path, &serde_json::to_vec(&record)?)?;
                record
            }
        };
        if queued {
            let proxy = self.release_mixed_proxy(active.as_ref().filter(|s| !s.profile.tun));
            let mixed = self.stop_mixed();
            // 即使本地租约清理失败，已提交的慢启动也必须收到停止请求。
            manager::stop_pending_tun()?;
            proxy?;
            mixed?;
        } else {
            tun::stop()?;
            self.stop_mixed()?;
        }
        if clear_enabled && self.path("enabled").try_exists()? {
            fs::remove_file(self.path("enabled"))?;
        }
        record.finish(retry)?;
        fs::remove_file(record_path)?;
        Ok("已停止，已释放本项目的网络接管".into())
    }

    fn switch_tun_to_mixed(&self, previous: &Snapshot, next: &Snapshot) -> Result<()> {
        if next.profile.system_proxy {
            ensure!(
                os::system_proxy(previous.profile.mixed_port)? != os::SystemProxy::Other,
                "当前网络服务已有其他系统代理，请解除冲突后再关闭 TUN"
            );
        }
        let record = NetworkRelease::capture(tun::loaded()?, None, true)?;
        let path = self.path("stop-network.json");
        private_write(&path, &serde_json::to_vec(&record)?)?;
        let switch = (|| -> Result<()> {
            self.release_listener_proxy(Some(previous))?;
            tun::suspend()?;
            // 新 mixed 可能使用相同的系统代理端口，先验收旧 TUN 的释放。
            record.finish(false)?;
            if let Some(notify) = self.on_tun_released {
                notify();
            }
            self.start_snapshot(next, true)?;
            if let Err(err) = tun::stop() {
                self.stop_mixed()
                    .with_context(|| format!("移除 TUN 启动项失败（{err:#}），撤销 mixed 失败"))?;
                return Err(err);
            }
            Ok(())
        })();
        if let Err(err) = switch {
            tun::resume()
                .with_context(|| format!("切换 mixed 失败（{err:#}），恢复原 TUN 也失败"))?;
            if previous.profile.system_proxy {
                self.sync_tun_proxy(&previous.profile)
                    .with_context(|| format!("切换 mixed 失败（{err:#}），恢复系统代理也失败"))?;
            }
            fs::remove_file(&path)?;
            private_write(&self.path("last-start-mode"), b"tun")?;
            return Err(err);
        }
        Ok(())
    }

    pub fn panel_update(&self, input: &str) -> Result<String> {
        Change::Panel(input.into()).submit()
    }
    pub fn set_network(&self, switch: NetworkSwitch, enabled: Option<bool>) -> Result<String> {
        // 持有服务锁后才读取配置，保留其他入口刚写入的节点、规则和另一个开关。
        Change::Network(switch, enabled).submit()
    }
    fn apply_network(&self, switch: NetworkSwitch, enabled: Option<bool>) -> Result<String> {
        let files = self.stored_files()?;
        let mut profile = files.profile()?;
        let saved = (profile.tun, profile.system_proxy);
        let running = self.is_enabled()?;
        // 独立切换只改当前点击的入口；另一个入口以实际接管状态为准。
        if running
            && self.stop_record()?.is_none()
            && let Some(mut active) = self.last()?
        {
            // 后台单队列内读取完整状态。正在替换的 TUN 会先完成验收或恢复。
            let state = if active.profile.tun {
                manager::network_state()?
            } else {
                None
            };
            match switch {
                NetworkSwitch::Tun => {
                    profile.system_proxy = match state {
                        Some(s) => s.proxy,
                        None => release::effective_proxy(active.profile.mixed_port)?,
                    }
                }
                NetworkSwitch::SystemProxy => {
                    if let Some(s) = &state
                        && s.tun
                        && !enabled.unwrap_or(!s.proxy)
                    {
                        // 释放正在运行的后台租约只需要现有协议，无需读取节点密码或重新校验内核配置。
                        profile.tun = true;
                        profile.system_proxy = false;
                        return self.with_saved_profile(
                            &files,
                            (saved != (true, false)).then_some(&profile),
                            || {
                                active.profile.system_proxy = false;
                                self.with_records(
                                    &[(Record::Applied, Some(&self.applied_bytes(&active)?))],
                                    || manager::set_system_proxy(false),
                                )?;
                                Ok("系统代理已关闭，TUN 继续运行".into())
                            },
                        );
                    }
                    profile.tun = match state {
                        Some(s) => s.tun,
                        None => {
                            tun::loaded()? && release::route_families(&release::owned_routes()?).0
                        }
                    }
                }
            }
        }
        let (name, value) = match switch {
            NetworkSwitch::Tun => ("TUN", &mut profile.tun),
            NetworkSwitch::SystemProxy => ("系统代理", &mut profile.system_proxy),
        };
        let requested = enabled.unwrap_or(!*value);
        *value = requested;
        let setting = if *value { "开" } else { "关" };
        let changed = saved != (profile.tun, profile.system_proxy);
        let mode = if matches!(switch, NetworkSwitch::Tun) && requested {
            ApplyMode::EnableTun
        } else {
            ApplyMode::Apply
        };
        let result = self.apply_profile(&files, profile, mode, changed)?;
        Ok(format!("{name}设置为{setting}。{result}"))
    }

    // 调用方持有服务锁，确保读取旧状态、校验、切换和回滚是同一次操作。
    pub(crate) fn apply_profile(
        &self,
        files: &ProfileFiles,
        p: Profile,
        mode: ApplyMode,
        save_profile: bool,
    ) -> Result<String> {
        let old = self.last()?;
        if mode == ApplyMode::Start
            && self.stop_record()?.is_none()
            && self.is_enabled()?
            && let Some(active) = &old
            && self.api(active, "version").is_ok()
            && ((!active.profile.tun && !active.profile.system_proxy)
                || (tun::loaded()? && !release::owned_routes()?.is_empty())
                || release::effective_proxy(active.profile.mixed_port)?)
        {
            return Ok("已在运行，保留当前 TUN 和系统代理设置".into());
        }
        let personal = save_profile.then(|| p.clone());
        let new = self.snapshot(p)?;
        self.check_snapshot(&new)?;
        self.with_saved_profile(files, personal.as_ref(), || self.activate_profile(&new, mode, old))
    }

    pub(super) fn activate_profile(
        &self,
        new: &Snapshot,
        mode: ApplyMode,
        mut old: Option<Snapshot>,
    ) -> Result<String> {
        let start_requested = matches!(mode, ApplyMode::Start | ApplyMode::Restart);
        let mut resuming_tun = false;
        if let Some(record) = self.stop_record()? {
            // 有恢复能力的后台可重新接管缓存中的地址。
            resuming_tun = start_requested
                && new.profile.tun
                && record.refresh_dns
                && !self.is_enabled()?
                && record.pending()?.is_none()
                && manager::current_protocol()?;
            if !resuming_tun {
                self.stop_service(true).context("上次停止尚未完成")?;
            }
        }
        let on = self.is_enabled()?;
        // 复用判断读取实际生效的配置。TUN 的只读比对在后台完成，密码不离开特权目录。
        let current_build = match old.as_ref().filter(|_| on) {
            Some(s) if s.profile.tun => tun::current_build()? && manager::current_protocol()?,
            Some(_) => os::mixed_uses_launcher(&self.path("runtime.json"), &self.dir)?,
            None => true,
        };
        let same_runtime = match old.as_ref().filter(|_| on && current_build) {
            Some(s) if s.profile.tun && new.profile.tun => {
                // 企业地址还决定直连 DNS 保护范围，即使未设必测也不能复用旧快照。
                s.profile.tun_checks.company_url == new.profile.tun_checks.company_url
                    && manager::match_runtime(new)?
                    && s.profile
                        .tun_checks
                        .required_targets(s.profile.mode)
                        .eq(new.profile.tun_checks.required_targets(new.profile.mode))
            }
            Some(s) if !s.profile.tun && !new.profile.tun => self.mixed_runtime_matches(new)?,
            _ => false,
        };
        if mode == ApplyMode::Refresh
            && same_runtime
            && let Some(active) = &old
            && active.profile.system_proxy == new.profile.system_proxy
            && self.api(active, "version").is_ok()
        {
            self.save_applied(new)?;
            return Ok("订阅已更新，当前连接继续使用原内核".into());
        }
        if !start_requested
            && on
            && current_build
            && let Some(active) = &old
            && self.api(active, "version").is_ok()
            && same_runtime
            && if new.profile.system_proxy {
                os::system_proxy(new.profile.mixed_port)? == os::SystemProxy::Active
            } else {
                !release::effective_proxy(new.profile.mixed_port)?
            }
        {
            self.with_records(
                &[(Record::Applied, Some(&self.applied_bytes(new)?))],
                || {
                    if new.profile.tun {
                        self.sync_reused_tun(&new.profile, mode)?;
                    }
                    Ok(())
                },
            )?;
            return Ok("当前配置已生效".into());
        }
        let previous_tun = on && old.as_ref().is_some_and(|s| s.profile.tun) && tun::registered()?;
        if new.profile.tun && !previous_tun && (on || start_requested) {
            if !on {
                self.guard_transition(new, None)?;
            }
            manager::prepare_tun()?;
        }
        let replace_tun = previous_tun && new.profile.tun;
        let suspend_tun = previous_tun && !new.profile.tun;
        if on && !replace_tun {
            if let Some(s) = old.as_mut().filter(|s| !s.profile.tun)
                && s.profile.nodes.iter().any(|n| n.requires_secret())
                && self.path("runtime.json").try_exists()?
            {
                s.recover_runtime_passwords(&serde_json::from_reader(File::open(
                    self.path("runtime.json"),
                )?)?)?;
            }
            self.guard_transition(new, old.as_ref())?;
        }
        let should_run = on || start_requested;
        let bytes = self.applied_bytes(new)?;
        let mut records = vec![(Record::Applied, Some(bytes.as_slice()))];
        if should_run {
            records.push((Record::Enabled, Some(b"1")));
        }
        if resuming_tun || suspend_tun {
            records.push((Record::StopNetwork, None));
        }
        self.with_records(&records, || {
            if let Some(previous) = old.as_ref().filter(|_| previous_tun) {
                if suspend_tun {
                    return self.switch_tun_to_mixed(previous, new);
                }
                self.guard_transition(new, Some(previous))?;
                return self.replace_tun(
                    previous,
                    new,
                    mode != ApplyMode::Restart
                        && same_runtime
                        && self.api(previous, "version").is_ok(),
                    mode,
                );
            }
            if on {
                self.stop_snapshot(old.as_ref())?;
            }
            if should_run && let Err(err) = self.start_snapshot(new, on) {
                if let Some(previous) = old.as_ref().filter(|_| on) {
                    self.start_snapshot(previous, true)
                        .with_context(|| format!("新配置失败（{err:#}），恢复原配置也失败"))?;
                }
                return Err(err);
            }
            Ok(())
        })?;
        Ok(if mode == ApplyMode::Start {
            "本地代理已启动"
        } else if should_run {
            "已运行，新配置已生效"
        } else {
            "配置已保存，服务保持停止"
        }
        .into())
    }
}

fn mixed_ready_timeout(runtime: &Value) -> Duration {
    let remote = runtime["route"]["rule_set"]
        .as_array()
        .is_some_and(|sets| sets.iter().any(|s| s["type"] == "remote"));
    Duration::from_secs(if remote { 60 } else { 7 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn personal_profile_is_private_and_independent_of_service_state() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = storage::open(dir.path())?;
        let original = c.personal_text()?;
        assert_eq!(serde_json::from_str::<Value>(&c.profile_text()?)?, serde_json::from_str::<Value>(config::DEFAULT_PROFILE)?);
        assert_eq!(fs::metadata(c.profile_location())?.mode() & 0o777, 0o600);
        let mut p = c.profile()?;
        p.mixed_port += 1;
        let candidate = c.with_saved_profile(&c.stored_files()?, Some(&p), || -> Result<()> { bail!("取消候选") });
        assert!(candidate.is_err());
        assert_eq!(c.personal_text()?, original);
        c.with_saved_profile(&c.stored_files()?, Some(&p), || Ok(()))?;
        assert_eq!(
            storage::open(dir.path())?.profile()?.mixed_port,
            p.mixed_port
        );
        Ok(())
    }

    #[test]
    fn invalid_restart_preserves_the_enabled_service_and_accepted_snapshot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = storage::open(dir.path())?;
        let original = c.personal_text()?;
        let accepted = c.snapshot(c.profile()?)?;
        let applied = c.applied_bytes(&accepted)?;
        c.with_records(
            &[
                (Record::Applied, Some(&applied)),
                (Record::Enabled, Some(b"1")),
            ],
            || Ok(()),
        )?;
        let mut candidate = serde_json::to_value(&accepted.profile)?;
        candidate["nodes"] =
            json!([{"tag":"office","server":"127.0.0.1","port":1080,"username":"account"}]);
        let candidate = serde_json::to_string(&candidate)?;
        let err = c
            .apply_action("panel-restart", Some(&candidate))
            .unwrap_err();
        assert!(format!("{err:#}").contains("密码"), "{err:#}");
        assert!(c.is_enabled()?);
        assert_eq!(fs::read(c.path("applied.json"))?, applied);
        assert_eq!(c.personal_text()?, original);
        Ok(())
    }

    #[test]
    fn mixed_launch_inputs_survive_deleting_the_user_cache() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let cache = home.join(".wayloom/cache");
        let c = storage::open(home)?;
        fs::create_dir_all(&cache)?;
        fs::write(c.path("enabled"), b"1")?;
        fs::write(c.path("last-start-mode"), b"mixed")?;
        fs::write(home.join(".wayloom/run/panel-state.json"), b"{}")?;
        let snapshot = c.snapshot(c.profile()?)?;
        let runtime = snapshot.render_in(&c.state_dir)?;
        private_write(&c.path("runtime.json"), &serde_json::to_vec(&runtime)?)?;
        c.save_applied(&snapshot)?;
        let previous = c.dir.join("stop-network.json");
        private_write(
            &previous,
            br#"{"routes":[],"proxy":null,"refresh_dns":true}"#,
        )?;
        private_write(&c.path("stop-network.json"), br#"{"routes":[],"proxy":null}"#)?;
        assert!(storage::open(home).err().unwrap().to_string().contains("冲突"));
        assert!(previous.exists() && c.path("stop-network.json").exists());
        fs::remove_file(c.path("stop-network.json"))?;
        fs::remove_dir_all(cache)?;
        let reopened = storage::open(home)?;
        assert!(!previous.exists());
        assert_eq!(fs::read(reopened.path("enabled"))?, b"1");
        assert_eq!(fs::read(reopened.path("last-start-mode"))?, b"mixed");
        assert_eq!(fs::read(home.join(".wayloom/run/panel-state.json"))?, b"{}");
        assert_eq!(fs::read_to_string(reopened.path("token"))?, snapshot.secret);
        assert!(reopened.last()?.is_some());
        assert!(reopened.mixed_runtime_matches(&snapshot)?);
        assert!(reopened.stop_record()?.unwrap().refresh_dns);
        Ok(())
    }

    #[test]
    fn activation_records_are_published_only_after_acceptance() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let c = storage::open(tmp.path())?;
        let original = c.personal_text()?;
        let applied = c.path("applied.json");
        let enabled = c.path("enabled");
        let cleanup = c.path("stop-network.json");
        let journal = c.state_dir.join("accepted-records.json");
        private_write(&applied, b"old")?;
        private_write(&cleanup, b"pending")?;
        let records: &[(Record, Option<&[u8]>)] = &[
            (Record::Applied, Some(b"new")),
            (Record::Enabled, Some(b"1")),
            (Record::StopNetwork, None),
        ];
        fs::create_dir(&enabled)?;
        assert!(
            c.with_records(records, || -> Result<()> {
                panic!("记录不可写时不能切换服务")
            })
            .is_err()
        );
        fs::remove_dir(&enabled)?;
        assert_eq!(fs::read(&applied)?, b"old");
        let mut p = c.profile()?;
        p.mixed_port += 1;
        let result = c.with_saved_profile(&c.stored_files()?, Some(&p), || {
            c.with_records(records, || {
                assert_eq!(fs::read(&applied)?, b"old");
                assert!(!enabled.exists() && cleanup.exists() && !journal.exists());
                File::open(tmp.path().join("missing-kernel")).context("启动失败")
            })
        });
        assert!(result.is_err());
        assert_eq!(c.personal_text()?, original);
        assert_eq!(fs::read(&applied)?, b"old");
        assert_eq!(fs::read(&cleanup)?, b"pending");
        assert!(!enabled.exists());
        // 启动成功后第二个目标暂时无法发布，重开时从已验收记录补齐剩余项目。
        let interrupted = c.with_saved_profile(&c.stored_files()?, Some(&p), || {
            c.with_records(records, || Ok(fs::create_dir(&enabled)?))
        });
        assert!(interrupted.unwrap_err().is::<storage::Accepted>() && journal.exists());
        fs::remove_dir(&enabled)?;
        let reopened = storage::open(tmp.path())?;
        assert_eq!(reopened.profile()?.mixed_port, p.mixed_port);
        assert_eq!(fs::read(applied)?, b"new");
        assert_eq!(fs::read(enabled)?, b"1");
        assert!(!cleanup.exists() && !journal.exists());
        Ok(())
    }

    #[test]
    fn killing_the_first_start_before_acceptance_leaves_it_disabled() -> Result<()> {
        use std::os::unix::process::ExitStatusExt;
        const TRIAL: &str = "WAYLOOM_TEST_INTERRUPTED_START";
        if let Some(root) = std::env::var_os(TRIAL) {
            let c = storage::open(Path::new(&root))?;
            let _lock = c.lock()?;
            return c.with_records(
                &[
                    (Record::Applied, Some(b"new")),
                    (Record::Enabled, Some(b"1")),
                ],
                || {
                    unsafe { libc::raise(libc::SIGKILL) };
                    bail!("测试子进程未收到 SIGKILL");
                },
            );
        }
        let dir = tempfile::tempdir()?;
        let outcome = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "platform::controller::tests::killing_the_first_start_before_acceptance_leaves_it_disabled",
            ])
            .env(TRIAL, dir.path())
            .output()?;
        assert_eq!(outcome.status.signal(), Some(libc::SIGKILL));
        let c = storage::open(dir.path())?;
        assert!(!c.path("enabled").exists() && c.last()?.is_none());
        Ok(())
    }

    #[test]
    fn only_rendered_remote_rules_extend_mixed_startup() {
        for (sets, seconds) in [
            (Value::Null, 7),
            (json!([{"type":"inline"},{"type":"local"}]), 7),
            (json!([{"type":"local"},{"type":"remote"}]), 60),
        ] {
            assert_eq!(
                mixed_ready_timeout(&json!({"route":{"rule_set":sets}})),
                Duration::from_secs(seconds)
            );
        }
    }

    #[test]
    fn mixed_reuse_requires_the_current_render_on_disk() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let c = Controller::in_directory(tmp.path());
        let mut doc: Value = serde_json::from_str(config::DEFAULT_PROFILE)?;
        doc["rules"] = json!([{"ip_cidr":["192.0.2.0/24"],"outbound":"direct"}]);
        let active = Snapshot {
            profile: serde_json::from_value(doc)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
            password_revisions: BTreeMap::new(),
        };
        let mut config = active.render_in(&c.state_dir)?;
        private_write(
            &c.path("runtime.json"),
            &serde_json::to_vec_pretty(&config)?,
        )?;
        assert!(c.mixed_runtime_matches(&active)?);
        config["route"]["rules"]
            .as_array_mut()
            .unwrap()
            .retain(|r| r["action"] != "resolve");
        private_write(&c.path("runtime.json"), &serde_json::to_vec(&config)?)?;
        assert!(!c.mixed_runtime_matches(&active)?);
        Ok(())
    }

    #[test]
    fn fresh_install_starts_with_only_a_local_listener() -> Result<()> {
        let profile: Profile = serde_json::from_str(config::DEFAULT_PROFILE)?;
        assert!(!profile.tun && !profile.system_proxy);
        assert_eq!(profile.mixed_port, 2080);
        Ok(())
    }

    #[test]
    fn tun_address_and_fakeip_follow_the_same_uplink_family() -> Result<()> {
        let mut s = Snapshot {
            profile: serde_json::from_str(config::DEFAULT_PROFILE)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
            password_revisions: BTreeMap::new(),
        };
        s.profile.tun = true;
        s.profile.mode = config::RoutingMode::Global;
        let v4 = s.render_with_tun_ipv6(false)?;
        let dual = s.render_with_tun_ipv6(true)?;
        assert_eq!(v4["inbounds"][1]["address"], json!(["172.30.254.1/30"]));
        assert_eq!(
            dual["inbounds"][1]["address"],
            json!(["172.30.254.1/30", "fd12:3456:789a::1/126"])
        );
        assert_eq!(v4["dns"]["servers"][1], dual["dns"]["servers"][1]);
        assert_eq!(dual["dns"]["servers"][1]["inet6_range"], "fc00:198:19::/96");
        assert_eq!(
            v4["dns"]["rules"][0],
            json!({"query_type":["AAAA"],"action":"predefined","rcode":"NOERROR"})
        );
        assert_eq!(v4["dns"]["rules"][1]["query_type"], json!(["A"]));
        for cfg in [&v4, &dual] {
            assert_eq!(cfg["dns"]["servers"][1]["inet4_range"], "198.19.0.0/16");
            os::input(
                Command::new(os::kernel()?).args(["check", "-c", "/dev/stdin"]),
                &serde_json::to_vec(cfg)?,
            )?;
        }
        assert_eq!(v4["route"], dual["route"]);
        assert_eq!(v4["outbounds"], dual["outbounds"]);
        Ok(())
    }

    #[test]
    fn fakeip_mappings_survive_dual_ipv4_dual_with_the_real_kernel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let port = std::net::UdpSocket::bind(("127.0.0.1", 0))?
            .local_addr()?
            .port();
        let mut s = Snapshot {
            profile: serde_json::from_str(config::DEFAULT_PROFILE)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
            password_revisions: BTreeMap::new(),
        };
        s.profile.tun = true;
        s.profile.mode = config::RoutingMode::Global;
        s.profile.real_ip_domains = vec!["Printer.Test.".into(), "+.Lab.Test.".into()];
        let mut addresses = BTreeMap::new();
        for (ipv6, names) in [
            (true, ["one.test.", "two.test."]),
            (false, ["three.test.", "one.test."]),
            (true, ["four.test.", "three.test."]),
        ] {
            let mut cfg = s.render_with_tun_ipv6(ipv6)?;
            // 用回环 DNS 入站复用真实的规则、Fake-IP 和磁盘缓存，避免修改机器的 TUN 与解析器。
            cfg["inbounds"] = json!([{"type":"direct","tag":"test-dns","network":"udp","listen":"127.0.0.1","listen_port":port}]);
            cfg["route"]["rules"] = json!([{"inbound":"test-dns","action":"hijack-dns"}]);
            // 给隔离解析器固定 A 和 AAAA 记录，以便区分真实应答、Fake-IP 和空应答。
            let uplink = cfg["dns"]["servers"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s["tag"] == "uplink")
                .unwrap();
            let records = ["192.0.2.71", "2001:db8::71"];
            *uplink = json!({"type":"hosts","tag":"uplink","predefined":{
                "printer.test":records,"lab.test":records,"deep.sub.lab.test":records
            }});
            cfg["experimental"]
                .as_object_mut()
                .unwrap()
                .remove("clash_api");
            cfg["log"]["level"] = json!("error");
            let path = dir.path().join("runtime.json");
            private_write(&path, &serde_json::to_vec(&cfg)?)?;
            let mut child = Command::new(os::kernel()?)
                .current_dir(dir.path())
                .args(["run", "-c"])
                .arg(path)
                .stdout(std::process::Stdio::null())
                .spawn()?;
            let query = |name: &str, kind: &str| -> Result<Option<std::net::IpAddr>> {
                let mut cmd = Command::new("/usr/bin/dig");
                cmd.args([
                    "@127.0.0.1",
                    "-p",
                    &port.to_string(),
                    "+tries=1",
                    "+time=1",
                    "+noall",
                    "+comments",
                    "+answer",
                    name,
                    kind,
                ]);
                let answer = os::output(&mut cmd)?;
                ensure!(answer.contains("status: NOERROR"), "{answer}");
                Ok(answer
                    .lines()
                    .filter(|l| l.starts_with(name))
                    .find_map(|l| l.split_whitespace().last()?.parse().ok()))
            };
            let check = (|| -> Result<()> {
                let deadline = std::time::Instant::now() + Duration::from_secs(4);
                let v6 = loop {
                    match query("ipv6.test.", "AAAA") {
                        Err(_) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50))
                        }
                        result => break result?,
                    }
                };
                ensure!(
                    if ipv6 {
                        v6.is_some_and(|a| a.to_string().starts_with("fc00:198:19:"))
                    } else {
                        v6.is_none()
                    },
                    "AAAA 应答异常：{v6:?}"
                );
                for name in ["printer.test.", "lab.test.", "deep.sub.lab.test."] {
                    let a = query(name, "A")?;
                    let aaaa = query(name, "AAAA")?;
                    ensure!(a == Some(records[0].parse()?), "{name} A 应答异常：{a:?}");
                    ensure!(
                        aaaa == ipv6.then_some(records[1].parse()?),
                        "{name} AAAA 应答异常：{aaaa:?}"
                    );
                }
                for name in names
                    .into_iter()
                    .chain(["child.printer.test.", "notlab.test."])
                {
                    let addr = query(name, "A")?.context("缺少 A 记录")?;
                    ensure!(
                        addr.to_string().starts_with("198.19."),
                        "地址来自其他地址池"
                    );
                    if let Some(saved) = addresses.get(name) {
                        ensure!(*saved == addr, "切换地址族后 {name} 原有地址失效");
                    } else {
                        ensure!(
                            !addresses.values().any(|v| *v == addr),
                            "旧地址被分配给新域名 {name}"
                        );
                        addresses.insert(name, addr);
                    }
                }
                Ok(())
            })();
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            let status = child.wait()?;
            check?;
            ensure!(status.success(), "内核退出异常：{status}");
        }
        Ok(())
    }

    #[test]
    fn toggling_system_proxy_keeps_the_same_tun_kernel() -> Result<()> {
        let mut s = Snapshot {
            profile: serde_json::from_str(config::DEFAULT_PROFILE)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
            password_revisions: BTreeMap::new(),
        };
        s.profile.tun = true;
        s.profile.system_proxy = false;
        s.profile.mixed_port = 12080;
        let before = s.tun_kernel().render()?;
        s.profile.system_proxy = true;
        assert_eq!(s.tun_kernel().render()?, before);
        assert!(s.profile.system_proxy);
        assert!(before["inbounds"].as_array().unwrap().iter().any(|i| {
            i["type"] == "mixed" && i["listen_port"] == 12080 && i["set_system_proxy"] == false
        }));
        Ok(())
    }

    #[test]
    fn invalid_editor_drafts_preserve_the_saved_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let controller = Controller::in_directory(dir.path());
        let original = config::DEFAULT_PROFILE;
        fs::write(controller.profile_location(), original)?;
        let mut invalid: Value = serde_json::from_str(original)?;
        invalid["rules"] = json!([{"domain":["example.org"],"outbound":"missing"}]);
        for (draft, reason) in [
            ("{".to_owned(), "line"),
            (invalid.to_string(), "第 1 条规则"),
        ] {
            let request = json!({"replace":{"base":original, "text":draft}});
            let error = controller
                .run_change(Change::Panel(request.to_string()))
                .unwrap_err();
            assert!(format!("{error:#}").contains(reason));
            assert_eq!(controller.profile_text()?, original);
        }
        Ok(())
    }

    #[test]
    fn single_outlet_edits_survive_a_later_policy_apply() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = storage::open(dir.path())?;
        let mut document = serde_json::to_value(c.profile()?)?;
        document["mode"] = json!("global");
        document["selected"] = json!("direct");
        document["nodes"] = json!([{"tag":"office","server":"192.0.2.1","port":1080}]);
        document["groups"] = json!([{"tag":"work","outbounds":["direct","office"],"selected":"direct"}]);
        c.with_saved_profile(&c.stored_files()?, Some(&serde_json::from_value(document)?), || Ok(()))?;

        let save = |changes: Value| -> Result<Profile> {
            let edit: PanelEdit = serde_json::from_value(json!({ "changes": changes }))?;
            let candidate = edit.merge_personal(&c)?;
            candidate.validate()?;
            c.with_saved_profile(&c.stored_files()?, Some(&candidate), || Ok(()))?;
            c.profile()
        };
        for changes in [
            json!({"service_selections": {"Models":"office"}}),
            json!({"group_selections": {"work":"office"}}),
        ] {
            let saved = save(changes)?;
            assert!(saved.mode == config::RoutingMode::Global);
            assert_eq!(saved.default_selection(), "direct");
        }
        let previous = c.personal_text()?;
        assert!(save(json!({"mode":"rule", "selected":"missing"})).is_err());
        assert_eq!(c.personal_text()?, previous);

        let applied = save(json!({"mode":"rule", "selected":"work"}))?;
        assert!(applied.mode == config::RoutingMode::Rule);
        assert_eq!(applied.default_selection(), "work");
        assert_eq!(applied.groups[0].selected, "office");
        assert_eq!(applied.service_groups.unwrap()["Models"], "office");
        Ok(())
    }

    #[test]
    fn panel_merges_only_changed_fields_and_rejects_a_stale_full_edit() -> Result<()> {
        let mut document: Value = serde_json::from_str(config::DEFAULT_PROFILE)?;
        document["system_proxy"] = json!(true);
        document["nodes"] = json!([{"tag":"office","server":"new.example","port":1080}]);
        document["groups"] =
            json!([{"tag":"work","outbounds":["office","direct"],"selected":"direct"}]);
        let current = document.to_string();
        let patch: PanelEdit = serde_json::from_value(json!({"changes": {
            "tun": true, "mode": "global", "group_selections":{"work":"office"}
        }}))?;
        let result = patch.merge(&current)?;
        assert!(result.system_proxy && result.tun);
        assert_eq!(result.nodes[0].server, "new.example");
        assert_eq!(result.groups[0].selected, "office");
        assert!(result.mode == config::RoutingMode::Global);
        document["groups"][0]["url_test"] =
            json!({"url":"https://example.test/", "interval":60,"tolerance":50});
        let manual: PanelEdit =
            serde_json::from_value(json!({"changes":{"group_selections":{"work":"office"}}}))?;
        assert!(manual.merge(&document.to_string()).is_err());
        let full = PanelEdit::Replace {
            base: config::DEFAULT_PROFILE.into(),
            text: config::DEFAULT_PROFILE.into(),
        };
        assert!(full.merge(&current).is_err());
        Ok(())
    }
}
