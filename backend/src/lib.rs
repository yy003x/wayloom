mod config;
mod credentials;
pub mod imports;
mod platform;
mod protocol;
mod rule_data;
mod speedtest;
mod storage;
use anyhow::{Context, Result, bail, ensure};
pub use config::{Profile, Snapshot};
pub use platform::{dns, manager, service};
use platform::{
    macos as os,
    release::{self, NetworkRelease},
    tun,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};
pub use storage::migrate_corplink;

pub fn private_write(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("缺少父目录")?)?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
pub struct Controller {
    pub dir: PathBuf,
    state_dir: PathBuf,
    profile_path: PathBuf,
    profile_issue: Option<String>,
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
enum ApplyMode {
    Apply,
    EnableTun,
    Refresh,
    Start,
}

impl Change {
    // 切换由独立会话完成。关闭终端只中断调用者等待，安装、验收及恢复仍由同一个锁持有者执行。
    fn submit(&self) -> Result<String> {
        let mut request = tempfile::tempfile()?;
        serde_json::to_writer(&mut request, self)?;
        request.rewind()?;
        let mut child = Command::new(std::env::current_exe()?);
        child.arg("service-change").stdin(request);
        unsafe {
            child.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let result = child.output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr).trim()
        );
        Ok(String::from_utf8(result.stdout)?.trim_end().into())
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum PanelEdit {
    Changes {
        tun: Option<bool>,
        system_proxy: Option<bool>,
        selected: Option<String>,
        mode: Option<config::RoutingMode>,
        #[serde(default)]
        group_selections: BTreeMap<String, String>,
    },
    Replace {
        base: String,
        text: String,
    },
}

impl PanelEdit {
    fn merge(self, current: &str) -> Result<Profile> {
        match self {
            Self::Changes {
                tun,
                system_proxy,
                selected,
                mode,
                group_selections,
            } => {
                let mut p: Profile = serde_json::from_str(current)?;
                if let Some(v) = tun {
                    p.tun = v;
                }
                if let Some(v) = system_proxy {
                    p.system_proxy = v;
                }
                if let Some(v) = selected {
                    p.selected = Some(v);
                }
                if let Some(mode) = mode {
                    p.mode = mode;
                }
                for (tag, selection) in group_selections {
                    let group = p
                        .groups
                        .iter_mut()
                        .find(|g| g.tag == tag)
                        .with_context(|| format!("节点组 {tag} 已改变，请重新读取设置"))?;
                    group.selected = selection;
                }
                Ok(p)
            }
            Self::Replace { base, text } => {
                ensure!(
                    base == current,
                    "配置已被其他入口修改，请重新读取后合并编辑"
                );
                Ok(serde_json::from_str(&text)?)
            }
        }
    }
}

impl Controller {
    #[cfg(test)]
    fn in_directory(dir: &Path) -> Self {
        Self {
            dir: dir.into(),
            state_dir: dir.into(),
            profile_path: dir.join("profile.json"),
            profile_issue: None,
        }
    }
    pub fn open() -> Result<Self> {
        let home = PathBuf::from(std::env::var("HOME")?);
        storage::open(&home)
    }
    fn lock(&self) -> Result<File> {
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path("control.lock"))?;
        f.lock()?;
        Ok(f)
    }
    fn path(&self, n: &str) -> PathBuf {
        match n {
            "runtime.json" | "token" | "applied.json" => self.state_dir.join(n),
            _ => self.dir.join(n),
        }
    }
    fn require_profile(&self) -> Result<()> {
        if let Some(issue) = &self.profile_issue {
            bail!("{issue}");
        }
        Ok(())
    }
    pub fn profile_text(&self) -> Result<String> {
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
    fn with_saved_profile<T>(
        &self,
        profile: Option<&Profile>,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let Some(profile) = profile else {
            return work();
        };
        self.require_profile()?;
        let path = self.profile_location();
        let previous = fs::read(path)?;
        let candidate = serde_json::to_vec_pretty(profile)?;
        if previous == candidate {
            return work();
        }
        // 持锁时先完成目标文件的原子替换；启动或校验失败则还原原文。
        private_write(path, &candidate).context("无法原子保存配置")?;
        match work() {
            Ok(value) => Ok(value),
            Err(e) => {
                ensure!(
                    fs::read(path)? == candidate,
                    "操作失败（{e:#}），配置文件已被外部修改，请核对当前配置"
                );
                private_write(path, &previous)
                    .with_context(|| format!("操作失败（{e:#}），还原配置文件也失败"))?;
                Err(e)
            }
        }
    }
    fn unresolved_snapshot(&self, mut p: Profile) -> Result<Snapshot> {
        // 个人配置以 password 为准，旧文件中的 credential 仅在读取生效快照时有意义。
        for n in &mut p.nodes {
            n.credential = None;
        }
        Ok(Snapshot {
            profile: p,
            passwords: BTreeMap::new(),
            secret: fs::read_to_string(self.path("token"))?,
        })
    }
    fn snapshot(&self, p: Profile) -> Result<Snapshot> {
        p.validate()?;
        self.unresolved_snapshot(p)
    }
    fn last(&self) -> Result<Option<Snapshot>> {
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
    fn check_snapshot(&self, s: &Snapshot) -> Result<()> {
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
        let profile: Profile = serde_json::from_str(text)?;
        self.check_snapshot(&self.snapshot(profile)?)
    }
    fn api(&self, s: &Snapshot, endpoint: &str) -> Result<Value> {
        if s.profile.tun {
            return service::tun_api(endpoint);
        }
        service::api(&os::mixed_job()?, s.profile.api_port, &s.secret, endpoint)
    }
    pub fn connections(&self) -> Result<Value> {
        ensure!(self.is_enabled()?, "服务已停止");
        self.api(&self.last()?.context("尚未应用配置")?, "connections")
    }
    fn stop_record(&self) -> Result<Option<NetworkRelease>> {
        match fs::read(self.path("stop-network.json")) {
            Ok(bytes) => Ok(Some(NetworkRelease::from_saved(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub fn status(&self) -> Result<Value> {
        let active = self.last()?;
        let tracked = self.is_enabled()?;
        let api = active
            .as_ref()
            .filter(|_| tracked)
            .and_then(|s| self.api(s, "version").ok())
            .filter(|v| v["version"].is_string());
        let record = self.stop_record()?;
        let p = active.map(|s| s.profile);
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
                Ok(None) if !tracked && record.refresh_dns => Some(match manager::dns_cleanup() {
                    Ok(manager::DnsCleanup::RefreshOrResume) => {
                        can_resume_tun = true;
                        "等待刷新系统 DNS 缓存".into()
                    }
                    Ok(manager::DnsCleanup::Refresh) => {
                        "等待刷新系统 DNS 缓存，可直接重试清理".into()
                    }
                    Ok(manager::DnsCleanup::UpdateHelper) => {
                        needs_helper_update = true;
                        "请更新 TUN 后台后重试清理或恢复 TUN".into()
                    }
                    Err(e) => {
                        needs_helper_update = true;
                        format!("无法连接 TUN 后台（{e:#}），请修复后台后重试")
                    }
                }),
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
        let state = if (record.is_some() && tracked) || cleanup_detail.is_some() {
            "cleanup_required"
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
            json!({"state":state,"ready":api.is_some(),"tun":live_tun.as_ref().ok(),"tun_ipv6":tun_ipv6,
           "tun_error":live_tun.err().map(|e| format!("{e:#}")),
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
        if s.profile.tun {
            tun::start(s)?;
            if let Err(e) = self.sync_tun_proxy(&s.profile) {
                self.stop_service()
                    .with_context(|| format!("设置系统代理失败（{e:#}），撤销启动也失败"))?;
                return Err(e);
            }
            return Ok(());
        }
        private_write(
            &self.path("runtime.json"),
            &serde_json::to_vec(&s.render_in(&self.state_dir)?)?,
        )?;
        if let Err(err) = os::start_mixed(&self.state_dir, &self.dir) {
            if !os::loaded()? {
                fs::remove_file(self.path("runtime.json"))?;
            }
            return Err(err);
        }
        // 首次启用在线规则集时，内核需要先下载规则才能开放控制口。
        let attempts = if s
            .profile
            .local_rules
            .iter()
            .chain(&s.profile.rules)
            .any(|r| !r.rule_set.is_empty())
        {
            500
        } else {
            60
        };
        for _ in 0..attempts {
            if self.api(s, "version").is_ok() {
                if !s.profile.system_proxy {
                    return Ok(());
                }
                match os::system_proxy(s.profile.mixed_port) {
                    Ok(os::SystemProxy::Active) => return Ok(()),
                    Ok(os::SystemProxy::Inactive) => {}
                    Ok(os::SystemProxy::Other) => {
                        self.stop_mixed()?;
                        bail!("已有其他 macOS 系统代理，请先关闭后再启用本项目系统代理");
                    }
                    Err(err) => {
                        self.stop_mixed()?;
                        return Err(err);
                    }
                }
            }
            thread::sleep(Duration::from_millis(120));
        }
        self.stop_mixed()?;
        bail!("sing-box 或所请求的系统代理未就绪，见服务日志")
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
        release::migrate_tun_proxy(&self.path("tun-system-proxy.json"))?;
        manager::set_system_proxy(p.system_proxy)
    }

    // 返回需要由旧版内核在退出时释放的端口。新后台在监听还存活时释放并核对租约。
    fn release_listener_proxy(&self, active: Option<&Snapshot>) -> Result<Option<u16>> {
        release::migrate_tun_proxy(&self.path("tun-system-proxy.json"))?;
        let registered = tun::registered()?;
        if registered && manager::supports_network_control()? {
            manager::set_system_proxy(false)?;
        } else if registered
            && let Some(s) = active.filter(|s| s.profile.tun && s.profile.system_proxy)
            && manager::legacy_kernel_sets_proxy()?
        {
            return Ok(Some(s.profile.mixed_port));
        }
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
        Ok(None)
    }

    fn replace_tun(
        &self,
        previous: &Snapshot,
        next: &Snapshot,
        reuse: bool,
        has_source: bool,
        mode: ApplyMode,
    ) -> Result<()> {
        release::migrate_tun_proxy(&self.path("tun-system-proxy.json"))?;
        if reuse {
            return self.sync_reused_tun(&next.profile, mode);
        }
        manager::prepare_tun(&next.profile)?;
        let port_changed = previous.profile.mixed_port != next.profile.mixed_port;
        if port_changed {
            self.release_listener_proxy(Some(previous))?;
        }
        if let Err(err) = manager::replace_with_proxy(next, (!has_source).then_some(previous)) {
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
    fn is_enabled(&self) -> Result<bool> {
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
        let _lock = self.lock()?;
        match change {
            Change::Action { op, edit } => self.apply_action(&op, edit.as_deref()),
            Change::StartWithTun => {
                let mut profile = self.profile()?;
                profile.tun = true;
                let mode = if self.is_enabled()? {
                    ApplyMode::EnableTun
                } else {
                    ApplyMode::Start
                };
                self.apply_profile(profile, mode, true)
            }
            Change::Panel(text) => {
                let edit: PanelEdit = serde_json::from_str(&text)?;
                let profile = edit.merge(&self.profile_text()?)?;
                if profile.tun
                    && self.is_enabled()?
                    && !tun::registered()?
                    && self.stop_record()?.is_none()
                {
                    manager::install_for_app()?;
                }
                self.apply_profile(profile, ApplyMode::Apply, true)
            }
            Change::Network(switch, enabled) => self.apply_network(switch, enabled),
            Change::Import(request) => self.apply_import_locked(request),
        }
    }
    fn apply_action(&self, op: &str, edit: Option<&str>) -> Result<String> {
        match op {
            "stop" => return self.stop_service(),
            "migrate-mixed-launcher" => {
                os::upgrade_mixed_launcher(&self.dir, &self.state_dir)?;
                return Ok(String::new());
            }
            "start" | "panel-start" => os::upgrade_mixed_launcher(&self.dir, &self.state_dir)?,
            "panel-sync-helper" => return self.sync_installed_helper(),
            "panel-tun-on" => {
                manager::install_for_app()?;
                return self.apply_network(NetworkSwitch::Tun, Some(true));
            }
            _ => {}
        }
        let p: Profile = if let Some(text) = edit {
            serde_json::from_str(text)?
        } else {
            self.profile()?
        };
        let mode = match op {
            "start" => ApplyMode::Start,
            "panel-start" => {
                if p.tun && (!self.is_enabled()? || self.stop_record()?.is_some()) {
                    manager::install_for_app()?;
                }
                ApplyMode::Start
            }
            "apply" => ApplyMode::Apply,
            _ => bail!("未知操作"),
        };
        self.apply_profile(p, mode, edit.is_some())
    }

    fn sync_installed_helper(&self) -> Result<String> {
        if !manager::update_if_installed()? {
            return Ok("首次开启 TUN 时将安装服务".into());
        }
        // 在配置锁内核对实时状态。同步 App 时不能开启已停止的 TUN 或写入启动偏好。
        if self.stop_record()?.is_none() && tun::loaded()? && !tun::current_build()? {
            release::migrate_tun_proxy(&self.path("tun-system-proxy.json"))?;
            tun::refresh_network()?;
            if !tun::current_build()? {
                // 早期后台没有保存可供新内核重载的快照，使用上次生效的配置迁移。
                let active = self.last()?.context("缺少上次生效的 TUN 配置")?;
                ensure!(active.profile.tun, "上次生效的配置与当前 TUN 不符");
                let mut candidate = active.clone();
                self.load_profile_passwords(&mut candidate, None)?;
                self.check_snapshot(&candidate)?;
                self.activate_profile(&candidate, ApplyMode::Apply, Some(active))?;
            }
        }
        Ok("TUN 服务已就绪".into())
    }

    fn stop_service(&self) -> Result<String> {
        let record_path = self.path("stop-network.json");
        let saved = self.stop_record()?;
        let retry = saved.is_some();
        let port = self.release_listener_proxy(self.last()?.as_ref())?;
        let record = match saved {
            Some(record) => record,
            None => {
                let loaded_tun = tun::loaded()?;
                let record =
                    NetworkRelease::capture(loaded_tun, port, loaded_tun || tun::registered()?)?;
                // 先保存本次接管的范围，App 退出或命令中断后仍能继续清理。
                private_write(&record_path, &serde_json::to_vec(&record)?)?;
                record
            }
        };
        tun::stop()?;
        self.stop_mixed()?;
        if self.path("enabled").try_exists()? {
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
        let port = self.release_listener_proxy(Some(previous))?;
        let mut record = NetworkRelease::capture(os::job_loaded(tun::JOB)?, port, true)?;
        record.suspended = true;
        let path = self.path("stop-network.json");
        private_write(&path, &serde_json::to_vec(&record)?)?;
        let switch = (|| -> Result<()> {
            tun::suspend()?;
            // 新 mixed 可能使用相同的系统代理端口，先验收旧 TUN 的释放。
            record.finish(false)?;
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
            if previous.profile.system_proxy && port.is_none() {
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
        let mut profile = self.profile()?;
        let saved = (profile.tun, profile.system_proxy);
        let running = self.is_enabled()?;
        // 独立切换只改当前点击的入口；另一个入口以实际接管状态为准。
        if running
            && self.stop_record()?.is_none()
            && let Some(mut active) = self.last()?
        {
            // 后台单队列内读取完整状态。正在替换的 TUN 会先完成验收或恢复。
            let state = if active.profile.tun && manager::supports_network_control()? {
                release::migrate_tun_proxy(&self.path("tun-system-proxy.json"))?;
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
                            (saved != (true, false)).then_some(&profile),
                            || {
                                manager::set_system_proxy(false)?;
                                if active.profile.system_proxy {
                                    active.profile.system_proxy = false;
                                    self.save_applied(&active)?;
                                }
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
        let result = self.apply_profile(profile, mode, changed)?;
        Ok(format!("{name}设置为{setting}。{result}"))
    }

    // 调用方持有服务锁，确保读取旧状态、校验、切换和回滚是同一次操作。
    fn apply_profile(&self, p: Profile, mode: ApplyMode, save_profile: bool) -> Result<String> {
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
        let new = self.snapshot(p)?;
        self.check_snapshot(&new)?;
        self.with_saved_profile(save_profile.then_some(&new.profile), || {
            self.activate_profile(&new, mode, old)
        })
    }

    fn activate_profile(
        &self,
        new: &Snapshot,
        mode: ApplyMode,
        mut old: Option<Snapshot>,
    ) -> Result<String> {
        let mut resuming_tun = false;
        if let Some(record) = self.stop_record()? {
            // 有恢复能力的后台可重新接管缓存中的地址。
            resuming_tun = mode == ApplyMode::Start
                && new.profile.tun
                && record.refresh_dns
                && !self.is_enabled()?
                && record.pending()?.is_none()
                && manager::supports_tun_profile(&new.profile)?;
            if !resuming_tun {
                self.stop_service().context("上次停止尚未完成")?;
            }
        }
        let on = self.is_enabled()?;
        // 复用判断读取实际生效的配置。TUN 的只读比对在后台完成，密码不离开特权目录。
        let current_build = match old.as_ref().filter(|_| on) {
            Some(s) if s.profile.tun => {
                tun::current_build()? && manager::supports_tun_profile(&new.profile)?
            }
            Some(_) => os::mixed_uses_launcher(&self.path("runtime.json"))?,
            None => true,
        };
        let (same_runtime, has_source) = match old.as_ref().filter(|_| on && current_build) {
            Some(s) if s.profile.tun && new.profile.tun => {
                let (same, source) = manager::match_runtime(new)?;
                (
                    same && serde_json::to_value(&s.profile.tun_checks)?
                        == serde_json::to_value(&new.profile.tun_checks)?,
                    source,
                )
            }
            Some(s) if !s.profile.tun && !new.profile.tun => {
                (self.mixed_runtime_matches(new)?, false)
            }
            _ => (false, false),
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
        if mode != ApplyMode::Start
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
            if new.profile.tun {
                self.sync_reused_tun(&new.profile, mode)?;
            }
            self.save_applied(new)?;
            return Ok("当前配置已生效".into());
        }
        let previous_tun = on && old.as_ref().is_some_and(|s| s.profile.tun) && tun::registered()?;
        if new.profile.tun && !previous_tun && (on || mode == ApplyMode::Start) {
            if !on {
                self.guard_transition(new, None)?;
            }
            manager::prepare_tun(&new.profile)?;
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
            // 旧版 TUN 无法通过新控制套接字自证。停用已核验身份的旧任务后，
            // start_snapshot 会按此时真正存在的路由和系统代理检查冲突。
            if mode == ApplyMode::Start || current_build || !previous_tun {
                self.guard_transition(new, old.as_ref())?;
            }
            if !suspend_tun {
                self.stop_snapshot(old.as_ref())?;
            }
        }
        let should_run = on || mode == ApplyMode::Start;
        let activated = if replace_tun {
            // 已注册的旧版本可能没有控制套接字。旧任务身份由安装器核对，
            // 候选内核仍在旧任务停用后按实际路由检查冲突。
            if current_build || old.as_ref().is_some_and(|s| self.api(s, "version").is_ok()) {
                self.guard_transition(new, old.as_ref())?;
            }
            let previous = old.as_ref().context("缺少当前 TUN 配置")?;
            self.replace_tun(
                previous,
                new,
                same_runtime && self.api(previous, "version").is_ok(),
                has_source,
                mode,
            )
        } else if let Some(previous) = old.as_ref().filter(|_| suspend_tun) {
            self.switch_tun_to_mixed(previous, new)?;
            Ok(())
        } else if should_run {
            self.start_snapshot(new, on)
        } else {
            Ok(())
        };
        if let Err(err) = activated {
            if on
                && !replace_tun
                && let Some(prev) = &old
            {
                self.start_snapshot(prev, true)
                    .with_context(|| format!("新配置失败（{err:#}），恢复原配置也失败"))?;
            }
            return Err(err);
        }
        self.save_applied(new)?;
        if should_run {
            private_write(&self.path("enabled"), b"1")?;
            if resuming_tun || suspend_tun {
                fs::remove_file(self.path("stop-network.json"))?;
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn upgrade_keeps_the_selected_profile_and_live_state() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let legacy = home.join("Library/Application Support/local-proxy");
        let default = home.join(".config/local-proxy/profile.json");
        let external = dir.path().join("external.json");
        fs::create_dir_all(&legacy)?;
        fs::create_dir_all(default.parent().unwrap())?;
        private_write(&default, b"old unused profile")?;
        private_write(&external, config::EXAMPLE.as_bytes())?;
        private_write(
            &legacy.join("profile-location.json"),
            &serde_json::to_vec(&external)?,
        )?;
        private_write(&legacy.join("token"), b"existing-token")?;
        let old_lock = File::create(legacy.join("control.lock"))?;
        let c = storage::open(home)?;
        assert_eq!(
            c.profile_location(),
            home.join(".config/wayloom/profile.json")
        );
        assert_eq!(c.dir, home.join(".cache/wayloom/sing-box"));
        assert_eq!(fs::read_link(&legacy)?, c.dir);
        assert_eq!(fs::read(c.path("token"))?, b"existing-token");
        assert_eq!(
            old_lock.metadata()?.ino(),
            fs::metadata(c.path("control.lock"))?.ino()
        );
        assert_eq!(c.profile_text()?, config::EXAMPLE);
        assert_eq!(fs::metadata(c.profile_location())?.mode() & 0o777, 0o600);
        let lock = c.lock()?;
        let mut p = c.profile()?;
        p.mixed_port += 4;
        let failed = c.with_saved_profile(Some(&p), || -> Result<()> {
            assert_eq!(c.profile()?.mixed_port, p.mixed_port);
            bail!("取消候选")
        });
        assert!(failed.is_err());
        assert_eq!(c.profile_text()?, config::EXAMPLE);
        c.with_saved_profile(Some(&p), || Ok(()))?;
        assert_eq!(c.profile()?.mixed_port, p.mixed_port);
        assert_eq!(fs::read_to_string(&external)?, config::EXAMPLE);
        assert_eq!(fs::read_to_string(&default)?, "old unused profile");
        drop(lock);
        assert_eq!(storage::open(home)?.profile()?.mixed_port, p.mixed_port);
        if unsafe { libc::geteuid() } != 0 {
            let parent = c.profile_location().parent().unwrap();
            fs::set_permissions(parent, fs::Permissions::from_mode(0o500))?;
            let attempted = std::cell::Cell::new(false);
            p.mixed_port += 1;
            let failed = c.with_saved_profile(Some(&p), || {
                attempted.set(true);
                Ok(())
            });
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
            assert!(failed.is_err() && !attempted.get());
        }
        Ok(())
    }

    #[test]
    fn existing_new_profile_wins_and_missing_legacy_target_is_reported() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let old = home.join("Library/Application Support/local-proxy");
        fs::create_dir_all(&old)?;
        private_write(
            &old.join("profile-location.json"),
            &serde_json::to_vec(&home.join("missing"))?,
        )?;
        let canonical = home.join(".config/wayloom/profile.json");
        let snapshot = json!({"profile":serde_json::from_str::<Value>(config::EXAMPLE)?});
        private_write(&old.join("applied.json"), &serde_json::to_vec(&snapshot)?)?;
        let c = storage::open(home)?;
        assert!(
            c.profile_text()
                .unwrap_err()
                .to_string()
                .contains("无法迁移原配置")
        );
        assert!(c.last()?.is_some());
        assert!(c.stop_record()?.is_none());
        assert!(!canonical.exists());
        private_write(&home.join("missing"), b"remounted profile")?;
        assert_eq!(storage::open(home)?.profile_text()?, "remounted profile");
        private_write(&canonical, b"already configured")?;
        assert_eq!(storage::open(home)?.profile_text()?, "already configured");
        let pointer: PathBuf =
            serde_json::from_slice(&fs::read(old.join("profile-location.json"))?)?;
        assert_eq!(pointer, home.join("missing"));
        // 已部署的 Build 24 可能留下指向新版文件的指针。
        private_write(
            &old.join("profile-location.json"),
            &serde_json::to_vec(&canonical)?,
        )?;
        assert_eq!(storage::open(home)?.profile_text()?, "already configured");
        assert!(!old.join("profile-location.json").exists());
        fs::remove_file(canonical)?;
        assert_eq!(storage::open(home)?.profile_text()?, config::EXAMPLE);
        Ok(())
    }

    #[test]
    fn mixed_launch_inputs_survive_deleting_the_user_cache() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let c = storage::open(home)?;
        let snapshot = c.snapshot(c.profile()?)?;
        let runtime = snapshot.render_in(&c.state_dir)?;
        private_write(&c.path("runtime.json"), &serde_json::to_vec(&runtime)?)?;
        c.save_applied(&snapshot)?;
        fs::remove_dir_all(home.join(".cache/wayloom"))?;
        let reopened = storage::open(home)?;
        assert_eq!(fs::read_to_string(reopened.path("token"))?, snapshot.secret);
        assert!(reopened.last()?.is_some());
        assert!(reopened.mixed_runtime_matches(&snapshot)?);
        Ok(())
    }

    #[test]
    fn mixed_reuse_requires_the_current_render_on_disk() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let c = Controller::in_directory(tmp.path());
        let mut doc: Value = serde_json::from_str(config::EXAMPLE)?;
        doc["rules"] = json!([{"ip_cidr":["192.0.2.0/24"],"outbound":"direct"}]);
        let active = Snapshot {
            profile: serde_json::from_value(doc)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
        };
        let mut config = active.render()?;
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
        let profile: Profile = serde_json::from_str(config::EXAMPLE)?;
        assert!(!profile.tun && !profile.system_proxy);
        assert_eq!(profile.mixed_port, 2080);
        Ok(())
    }

    #[test]
    fn tun_address_and_fakeip_follow_the_same_uplink_family() -> Result<()> {
        let mut s = Snapshot {
            profile: serde_json::from_str(config::EXAMPLE)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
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
            profile: serde_json::from_str(config::EXAMPLE)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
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
                            thread::sleep(Duration::from_millis(50))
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
            profile: serde_json::from_str(config::EXAMPLE)?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: BTreeMap::new(),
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
    fn panel_merges_only_changed_fields_and_rejects_a_stale_full_edit() -> Result<()> {
        let mut document: Value = serde_json::from_str(config::EXAMPLE)?;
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
        let full = PanelEdit::Replace {
            base: config::EXAMPLE.into(),
            text: config::EXAMPLE.into(),
        };
        assert!(full.merge(&current).is_err());
        Ok(())
    }
}
