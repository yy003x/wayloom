mod config;
mod platform;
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
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

pub fn private_write(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("缺少父目录")?)?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
pub struct Controller {
    pub dir: PathBuf,
    profile_path: PathBuf,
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApplyMode {
    Apply,
    StartSaved,
    StartWithTun,
}

impl ApplyMode {
    fn prepare(self, p: &mut Profile) -> bool {
        if self == Self::StartWithTun && (!p.tun || p.system_proxy) {
            p.tun = true;
            p.system_proxy = false;
            return true;
        }
        false
    }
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
    pub fn open() -> Result<Self> {
        let home = PathBuf::from(std::env::var("HOME")?);
        let dir = home.join("Library/Application Support/local-proxy");
        let config_dir = home.join(".config/local-proxy");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&config_dir)?;
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let c = Self {
            dir,
            profile_path: config_dir.join("profile.json"),
        };
        let _lock = c.lock()?;
        if !c.profile_path.try_exists()? {
            private_write(&c.profile_path, config::EXAMPLE.as_bytes())?;
        }
        if !c.path("token").exists() {
            private_write(
                &c.path("token"),
                os::output(&mut Command::new("/usr/bin/uuidgen"))?.as_bytes(),
            )?;
        }
        Ok(c)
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
        self.dir.join(n)
    }
    pub fn profile_text(&self) -> Result<String> {
        Ok(fs::read_to_string(&self.profile_path)?)
    }
    pub fn profile(&self) -> Result<Profile> {
        Ok(serde_json::from_str(&self.profile_text()?)?)
    }
    fn snapshot(&self, p: Profile) -> Result<Snapshot> {
        p.validate()?;
        let mut passwords = BTreeMap::new();
        for n in &p.nodes {
            if !n.username.is_empty() && n.password.is_none() {
                let pass = os::keychain_password(&n.tag).with_context(|| {
                    format!("请在钥匙串为 {} 保存服务 local-proxy.socks 的密码", n.tag)
                })?;
                passwords.insert(n.tag.clone(), pass);
            }
        }
        Ok(Snapshot {
            profile: p,
            passwords,
            secret: fs::read_to_string(self.path("token"))?,
        })
    }
    fn last(&self) -> Result<Option<Snapshot>> {
        match fs::read(self.path("applied.json")) {
            Ok(s) => Ok(Some(serde_json::from_slice(&s)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn mixed_runtime_matches(&self, active: &Snapshot) -> Result<bool> {
        match fs::read(self.path("runtime.json")) {
            Ok(bytes) => Ok(
                serde_json::from_slice::<Value>(&bytes).ok().as_ref() == Some(&active.render()?)
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn check_snapshot(&self, s: &Snapshot) -> Result<()> {
        os::input(
            Command::new(os::kernel()?).args(["check", "-c", "/dev/stdin"]),
            &serde_json::to_vec(&s.render()?)?,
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
        let live_tun = if let Some(record) = &record {
            record.remaining_routes().map(|r| !r.is_empty())
        } else {
            tun::loaded().and_then(|loaded| {
                if loaded {
                    release::owned_routes().map(|r| !r.is_empty())
                } else {
                    Ok(false)
                }
            })
        };
        let mut can_resume_tun = false;
        let cleanup_detail = if let Some(record) = &record {
            match record.pending() {
                Ok(None) if !tracked && record.refresh_dns => {
                    can_resume_tun = true;
                    Some("等待刷新系统 DNS 缓存".into())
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
        let state = if (record.is_some() && tracked) || cleanup_detail.is_some() {
            "cleanup_required"
        } else if api.is_some() {
            "running"
        } else if tracked {
            "unhealthy"
        } else {
            "stopped"
        };
        let proxy = p
            .as_ref()
            .map(|p| release::effective_proxy(p.mixed_port))
            .transpose();
        let corplink_nodes: Vec<_> = p
            .iter()
            .flat_map(|p| &p.nodes)
            .filter(|n| n.is_corplink())
            .map(|n| n.tag.as_str())
            .collect();
        Ok(
            json!({"state":state,"ready":api.is_some(),"tun":live_tun.as_ref().ok(),
           "tun_error":live_tun.err().map(|e| format!("{e:#}")),
           "cleanup_detail":cleanup_detail,"can_resume_tun":can_resume_tun,
           "system_proxy":proxy.as_ref().ok().map(|v| v.unwrap_or(false)),
           "system_proxy_error":proxy.err().map(|e| format!("{e:#}")),
           "mixed_port":p.as_ref().map(|v|v.mixed_port),"version":api.and_then(|v|v.get("version").cloned()),
           "tun_checks":p.as_ref().map(|v|&v.tun_checks),
           "dns_upstream":p.as_ref().map(Profile::dns_upstream),"mode":p.as_ref().map(|p|p.mode),
           "corplink_nodes":corplink_nodes,
           "profile":self.profile_path}),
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
            return tun::start(s);
        }
        private_write(
            &self.path("runtime.json"),
            &serde_json::to_vec(&s.render()?)?,
        )?;
        os::start_mixed(&self.dir)?;
        // 首次启用在线规则集时，内核需要先下载规则才能开放控制口。
        let attempts = if s.profile.rules.iter().any(|r| !r.rule_set.is_empty()) {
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
                        os::stop_mixed()?;
                        bail!("已有其他 macOS 系统代理，请先关闭后再启用本项目系统代理");
                    }
                    Err(err) => {
                        os::stop_mixed()?;
                        return Err(err);
                    }
                }
            }
            thread::sleep(Duration::from_millis(120));
        }
        os::stop_mixed()?;
        bail!("sing-box 或所请求的系统代理未就绪，见服务日志")
    }
    fn stop_snapshot(&self, s: Option<&Snapshot>) -> Result<()> {
        if s.is_some_and(|s| s.profile.tun) || tun::registered()? {
            tun::stop()?;
        }
        os::stop_mixed()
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
                self.apply_profile(self.profile()?, ApplyMode::StartWithTun, false)
            }
            Change::Panel(text) => {
                let edit: PanelEdit = serde_json::from_str(&text)?;
                self.apply_profile(edit.merge(&self.profile_text()?)?, ApplyMode::Apply, true)
            }
            Change::Network(switch, enabled) => self.apply_network(switch, enabled),
        }
    }
    fn apply_action(&self, op: &str, edit: Option<&str>) -> Result<String> {
        if op == "stop" {
            return self.stop_service();
        }
        let p: Profile = if let Some(text) = edit {
            serde_json::from_str(text)?
        } else {
            self.profile()?
        };
        let mode = match op {
            "start" => ApplyMode::StartSaved,
            "apply" => ApplyMode::Apply,
            _ => bail!("未知操作"),
        };
        self.apply_profile(p, mode, edit.is_some())
    }

    fn stop_service(&self) -> Result<String> {
        let record_path = self.path("stop-network.json");
        let saved = self.stop_record()?;
        let retry = saved.is_some();
        let record = match saved {
            Some(record) => record,
            None => {
                let active = self.last()?;
                let managed = self.is_enabled()?;
                let port = active
                    .as_ref()
                    .filter(|s| managed && s.profile.system_proxy)
                    .map(|s| s.profile.mixed_port);
                let loaded_tun = tun::loaded()?;
                let record =
                    NetworkRelease::capture(loaded_tun, port, loaded_tun || tun::registered()?)?;
                // 先保存本次接管的范围，App 退出或命令中断后仍能继续清理。
                private_write(&record_path, &serde_json::to_vec(&record)?)?;
                record
            }
        };
        tun::stop()?;
        os::stop_mixed()?;
        if self.path("enabled").try_exists()? {
            fs::remove_file(self.path("enabled"))?;
        }
        record.finish(retry)?;
        fs::remove_file(record_path)?;
        Ok("已停止，已释放本项目的网络接管".into())
    }

    fn switch_tun_to_mixed(&self, previous: &Snapshot, next: &Snapshot) -> Result<()> {
        let port = previous
            .profile
            .system_proxy
            .then_some(previous.profile.mixed_port);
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
                os::stop_mixed()
                    .with_context(|| format!("移除 TUN 启动项失败（{err:#}），撤销 mixed 失败"))?;
                return Err(err);
            }
            Ok(())
        })();
        if let Err(err) = switch {
            tun::resume()
                .with_context(|| format!("切换 mixed 失败（{err:#}），恢复原 TUN 也失败"))?;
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
        let (name, value) = match switch {
            NetworkSwitch::Tun => ("TUN", &mut profile.tun),
            NetworkSwitch::SystemProxy => ("系统代理", &mut profile.system_proxy),
        };
        let requested = enabled.unwrap_or(!*value);
        let changed = requested != *value;
        *value = requested;
        let setting = if *value { "开" } else { "关" };
        let result = self.apply_profile(profile, ApplyMode::Apply, changed)?;
        Ok(format!("{name}设置为{setting}。{result}"))
    }

    // 调用方持有服务锁，确保读取旧状态、校验、切换和回滚是同一次操作。
    fn apply_profile(&self, mut p: Profile, mode: ApplyMode, save_profile: bool) -> Result<String> {
        let mut resuming_tun = false;
        if let Some(record) = self.stop_record()? {
            // 旧后台无法刷新 DNS 时仍允许恢复原 TUN，缓存里的地址会重新可达。
            resuming_tun = mode != ApplyMode::Apply
                && (p.tun || mode == ApplyMode::StartWithTun)
                && record.refresh_dns
                && !self.is_enabled()?
                && record.pending()?.is_none();
            if !resuming_tun {
                self.stop_service().context("上次停止尚未完成")?;
            }
        }
        let old = self.last()?;
        let on = self.is_enabled()?;
        if mode != ApplyMode::Apply
            && on
            && let Some(active) = &old
            && self.api(active, "version").is_ok()
        {
            // App 与 Make 在同一把锁内检查实际控制端，重复启动保留当前进程和模式。
            return Ok("已在运行，保留当前 TUN 和系统代理设置".into());
        }
        let save_profile = mode.prepare(&mut p) || save_profile;
        let new = self.snapshot(p)?;
        self.check_snapshot(&new)?;
        if new.profile.tun && (on || mode != ApplyMode::Apply) {
            if !on {
                self.guard_transition(&new, None)?;
            }
            // 在退出当前服务前确认已安装的后台可用。
            manager::prepare_tun()?;
        }
        let current_build = match old.as_ref().filter(|_| on) {
            Some(s) if s.profile.tun => tun::current_build()?,
            Some(s) => os::mixed_uses_launcher()? && self.mixed_runtime_matches(s)?,
            None => true,
        };
        let applied = serde_json::to_vec(&new)?;
        let profile = serde_json::to_vec_pretty(&new.profile)?;
        if mode == ApplyMode::Apply
            && on
            && current_build
            && let Some(active) = &old
            && self.api(active, "version").is_ok()
            && serde_json::to_vec(active)? == applied
        {
            if save_profile {
                private_write(&self.profile_path, &profile)?;
            }
            return Ok("当前配置已生效".into());
        }
        let previous_tun = on && old.as_ref().is_some_and(|s| s.profile.tun) && tun::registered()?;
        let replace_tun = previous_tun && new.profile.tun;
        let suspend_tun = previous_tun && !new.profile.tun;
        if on && !replace_tun {
            // 旧版 TUN 无法通过新控制套接字自证。停用已核验身份的旧任务后，
            // start_snapshot 会按此时真正存在的路由和系统代理检查冲突。
            if mode == ApplyMode::StartWithTun || current_build || !previous_tun {
                self.guard_transition(&new, old.as_ref())?;
            }
            if !suspend_tun {
                self.stop_snapshot(old.as_ref())?;
            }
        }
        let should_run = on || mode != ApplyMode::Apply;
        let activated = if replace_tun {
            // 已注册的旧版本可能没有控制套接字。旧任务身份由安装器核对，
            // 候选内核仍在旧任务停用后按实际路由检查冲突。
            if current_build || old.as_ref().is_some_and(|s| self.api(s, "version").is_ok()) {
                self.guard_transition(&new, old.as_ref())?;
            }
            tun::install(&new, true)
        } else if let Some(previous) = old.as_ref().filter(|_| suspend_tun) {
            self.switch_tun_to_mixed(previous, &new)?;
            Ok(())
        } else if should_run {
            self.start_snapshot(&new, on)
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
        private_write(&self.path("applied.json"), &applied)?;
        if save_profile {
            private_write(&self.profile_path, &profile)?;
        }
        if should_run {
            private_write(&self.path("enabled"), b"1")?;
            if resuming_tun || suspend_tun {
                fs::remove_file(self.path("stop-network.json"))?;
            }
        }
        Ok(if mode == ApplyMode::StartWithTun {
            "TUN 已开启，系统代理已关闭"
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

    #[test]
    fn mixed_reuse_requires_the_current_render_on_disk() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let c = Controller {
            dir: tmp.path().into(),
            profile_path: tmp.path().join("profile.json"),
        };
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
    fn make_start_uses_tun_for_stopped_profiles() -> Result<()> {
        for (tun, system_proxy) in [(false, false), (true, false), (true, true), (false, true)] {
            let mut p: Profile = serde_json::from_str(config::EXAMPLE)?;
            p.tun = tun;
            p.system_proxy = system_proxy;
            p.mixed_port = 12080;
            let mut expected = serde_json::to_value(&p)?;
            assert!(!ApplyMode::StartSaved.prepare(&mut p));
            assert_eq!(serde_json::to_value(&p)?, expected);
            expected["tun"] = json!(true);
            expected["system_proxy"] = json!(false);
            assert_eq!(
                ApplyMode::StartWithTun.prepare(&mut p),
                !tun || system_proxy
            );
            assert_eq!(serde_json::to_value(&p)?, expected);
            assert!(!ApplyMode::StartWithTun.prepare(&mut p));
        }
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
