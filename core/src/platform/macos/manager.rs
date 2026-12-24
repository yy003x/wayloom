use super::{
    ipv6,
    macos::{app_bundle, job_loaded, kernel, output},
    network_watch, release, service, tun,
};
use crate::Snapshot;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::Shutdown,
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, MetadataExt, PermissionsExt, chown},
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

pub use super::bundled_service::run as run_bundled;
mod migration;
mod registration;
pub(super) use migration::JOURNAL as MIGRATION_JOURNAL;
pub use migration::migrate_legacy;
pub(super) const ROOT: &str = "/private/var/db/io.wayloom.manager";
const SOCKET: &str = "/private/var/run/io.wayloom.manager.sock";
pub(super) const INSTALLED: &str = "/private/var/db/io.wayloom.services/manager";
const LEGACY: &str = "/Library/LaunchDaemons/io.localproxy.manager.plist";
const TUN_PLIST: &str = include_str!("../../../../launchd/io.wayloom.tun.plist");
const JOB_SCRIPT: &str = concat!(
    include_str!("../../../../scripts/sing-box-job.sh"),
    "\n",
    include_str!("../../../../scripts/sing-box-tun.sh")
);
const LIMIT: u64 = 8 << 20;
// 协议 31 随快照传递签名规则，旧后台只用于清理。
const PROTOCOL_VERSION: &str = "31";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request<T> {
    Build,
    ProtocolVersion,
    Start(T),
    Replace(T),
    MatchRuntime(T),
    SetCompanyProbe(Option<String>),
    SetOptionalCompanyProbe(Option<String>),
    ReplaceWithProxy(T),
    RefreshNetwork,
    CheckNetwork,
    NetworkState,
    SetSystemProxy(bool),
    Suspend,
    Resume,
    Stop,
    RepairRoutes,
    RefreshDns,
    Logs,
}

fn peer_uid(socket: &UnixStream) -> Result<u32> {
    let (mut uid, mut gid) = (0, 0);
    // getpeereid 返回内核记录的对端身份，客户端参数不参与授权。
    let rc = unsafe { libc::getpeereid(socket.as_raw_fd(), &mut uid, &mut gid) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(uid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TunManager {
    Bundled,
    Legacy,
}

impl TunManager {
    pub(super) fn active() -> Result<Self> {
        let legacy_tun = tun::legacy_registered()?;
        if !legacy_tun && !Path::new(LEGACY).try_exists()? {
            return Ok(Self::Bundled);
        }
        Self::during_migration(legacy_tun, tun::bundled_registered()?)
    }

    fn during_migration(legacy_tun: bool, bundled_tun: bool) -> Result<Self> {
        // 停止后旧 TUN 的 plist 已移除，旧管理服务仍持有路由清理记录，直到迁移完成。
        match (legacy_tun, bundled_tun) {
            (true, true) => bail!("新旧 TUN 正在交接，请稍后重试"),
            (_, false) => Ok(Self::Legacy),
            (false, true) => Ok(Self::Bundled),
        }
    }

    fn call_with_timeout(self, request: Request<&Snapshot>, timeout: Duration) -> Result<String> {
        let socket = match self {
            Self::Bundled => UnixStream::connect(SOCKET).context("专用后台服务未连接")?,
            Self::Legacy => UnixStream::connect("/private/var/run/io.localproxy.manager.sock")
                .context("旧管理服务未连接")?,
        };
        ensure!(peer_uid(&socket)? == 0, "后台服务身份异常");
        request.send(socket, timeout)
    }

    pub(super) fn call(self, request: Request<&Snapshot>) -> Result<String> {
        self.call_with_timeout(request, Duration::from_secs(240))
    }

    pub(super) fn stop_or_suspend(self, request: Request<&Snapshot>) -> Result<()> {
        if self == Self::Bundled {
            ensure_installed()?;
        }
        self.call(request).map(|_| ())
    }

    fn network_state(self) -> Result<Option<NetworkState>> {
        Ok(serde_json::from_str(&self.call(Request::NetworkState)?)?)
    }

    fn support(self) -> Result<TunSupport> {
        if self == Self::Bundled && !is_installed()? {
            return Ok(TunSupport::Unsupported);
        }
        let support = TunSupport::from_version(&self.call(Request::ProtocolVersion)?);
        Ok(match (self, support) {
            (Self::Legacy, TunSupport::Current) => TunSupport::CleanupOnly,
            (_, support) => support,
        })
    }
}

impl Request<&Snapshot> {
    // 新配置和迁移验收始终发给 App 后台，旧协议仅用于管理已存在的 TUN。
    pub(super) fn call(self) -> Result<String> {
        let starts_kernel = matches!(
            self,
            Self::Start(_) | Self::Replace(_) | Self::ReplaceWithProxy(_) | Self::RefreshNetwork
        );
        let result = TunManager::Bundled.call(self);
        // 有些签名约束在 launchd 首次尝试启动可执行文件时才会判定失败。
        if starts_kernel
            && result.is_err()
            && let Err(reason) = registration::check()
        {
            return result.context(reason);
        }
        result
    }

    fn encode(&self) -> Result<Vec<u8>> {
        // 后台无须访问用户目录，回滚与切网均从已接纳的快照恢复规则数据。
        let bytes = match self {
            Self::Start(s) | Self::Replace(s) | Self::MatchRuntime(s) | Self::ReplaceWithProxy(s)
                if s.profile.rule_pack.is_some() => {
                    let needs_pack = s.profile.with_services()?.uses_local_rule_sets();
                    let mut source = (*s).clone();
                    let selected = source.profile.rule_pack.as_mut().unwrap();
                    if !needs_pack {
                        selected.transport = None;
                    } else if selected.transport.is_none() {
                        selected.transport = Some(crate::rule_data::stored(&selected.id)?);
                    }
                    let request = match self {
                        Self::Start(_) => Request::Start(&source),
                        Self::Replace(_) => Request::Replace(&source),
                        Self::MatchRuntime(_) => Request::MatchRuntime(&source),
                        _ => Request::ReplaceWithProxy(&source),
                    };
                    serde_json::to_vec(&request)?
                }
            _ => serde_json::to_vec(self)?,
        };
        ensure!(bytes.len() as u64 <= LIMIT, "TUN 配置超过大小限制");
        Ok(bytes)
    }

    fn send(&self, mut socket: UnixStream, timeout: Duration) -> Result<String> {
        let bytes = self.encode()?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        // 包括候选 TUN 的就绪、最多四条业务探测和原配置恢复。
        socket.set_read_timeout(Some(timeout))?;
        socket.write_all(&bytes)?;
        socket.shutdown(Shutdown::Write)?;
        let reply: Result<String, String> = serde_json::from_reader(socket)?;
        reply.map_err(anyhow::Error::msg)
    }
}

fn digest(path: &Path) -> Result<String> {
    output(
        Command::new("/usr/bin/openssl")
            .args(["dgst", "-sha256"])
            .stdin(File::open(path)?),
    )
}

fn installer(action: &str) -> Result<()> {
    if action != "uninstall" {
        registration::register()?;
    }
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args([
        "-e",
        include_str!("../../../../scripts/sing-box-admin.applescript"),
        "--",
        include_str!("../../../../scripts/sing-box-manager.sh"),
        "local-proxy-manager",
        action,
    ])
    .arg(unsafe { libc::getuid() }.to_string());
    if action != "uninstall" {
        crate::desktop::operation_phase("正在校验 TUN 服务与内核")?;
        let controller = std::env::current_exe()?;
        let kernel = kernel()?.canonicalize()?;
        let (app_hash, kernel_hash) = (digest(&controller)?, digest(&kernel)?);
        if !Path::new(LEGACY).try_exists()?
            && Request::Build
                .call()
                .is_ok_and(|build| build == format!("{app_hash} {kernel_hash}"))
        {
            return Ok(());
        }
        cmd.arg(controller)
            .arg(app_hash)
            .arg(kernel)
            .arg(kernel_hash)
            .arg("bundled");
        if let Some(dir) = std::env::var_os("WAYLOOM_OPERATION_DIR") {
            cmd.arg(std::process::id().to_string()).arg(dir);
        }
    }
    crate::desktop::operation_phase("等待 macOS 管理员授权")?;
    output(&mut cmd)?;
    crate::desktop::operation_phase("正在确认 TUN 后台服务状态")?;
    Ok(())
}

pub fn install() -> Result<()> {
    installer("install")
}

pub(crate) fn install_for_app() -> Result<()> {
    if !update_if_installed()? {
        install()?;
    }
    Ok(())
}

pub(crate) fn update_if_installed() -> Result<bool> {
    // 旧版启动约束可能已阻止管理服务运行。修复注册前不能依赖它的套接字。
    if is_installed()? {
        installer("update")?;
    } else if Path::new(LEGACY).try_exists()? {
        installer("install")?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn is_installed() -> Result<bool> {
    Ok(Path::new(INSTALLED).try_exists()?)
}

pub fn uninstall() -> Result<()> {
    ensure!(!tun::bundled_registered()?, "请先关闭 TUN 再卸载后台服务");
    // 安装可能只创建了受保护的版本目录，管理员脚本还会复核所有者和系统代理租约。
    if is_installed()? || Path::new(ROOT).try_exists()? {
        installer("uninstall")?;
    }
    // App 注册早于管理员授权。取消授权或上次注销失败时，安装标记可能已经不存在。
    registration::unregister()
}

pub(crate) fn ensure_installed() -> Result<()> {
    ensure!(
        is_installed()?,
        "请先在「设置 → TUN 后台服务」点击安装，或运行 make sing-box install-helper"
    );
    // 开机或 launchd 恢复时给监听套接字时间，日常命令不会重新请求管理员批准。
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match ready() {
            Err(e)
                if std::time::Instant::now() < deadline
                    && e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                        matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                        )
                    }) =>
            {
                thread::sleep(Duration::from_millis(100));
            }
            result => {
                return result.context("后台服务不可用，可用 make sing-box install-helper 修复");
            }
        }
    }
}

pub fn ready() -> Result<()> {
    Request::Build.call().map(|_| ())
}

pub(super) fn needs_queued_stop() -> Result<bool> {
    // Build 与启动请求串行。未能及时确认空闲时，直接在同一队列提交停止请求。
    let manager = TunManager::active()?;
    Ok((manager == TunManager::Legacy || is_installed()?)
        && manager
            .call_with_timeout(Request::Build, Duration::from_secs(2))
            .is_err())
}

pub(super) fn stop_pending_tun() -> Result<()> {
    TunManager::active()?
        .call(Request::Stop)
        .context("等待 TUN 后台结束先前操作并停止失败")?;
    // 排队期间才创建的网卡不会出现在停止前的快照里，由后台按停止时记录的归属清理。
    if !release::owned_routes()?.is_empty() {
        repair_routes()?;
        ensure!(
            release::owned_routes()?.is_empty(),
            "停止后仍有 TUN 路由待清理"
        );
    }
    Ok(())
}

pub(crate) fn prepare_tun() -> Result<()> {
    // 替换配置会先停掉现有内核，须在此之前确认新旧槽位共用的入口还能启动。
    if is_installed()? {
        registration::check()?;
    }
    ensure_installed()?;
    // 只有显式安装或升级才请求授权，普通启停只通过已批准的套接字执行。
    ensure!(
        current_protocol().context("请在「设置」检查 TUN 后台服务")?,
        "TUN 后台版本不支持当前配置。请在「设置 → TUN 后台服务」点击「安装」更新，然后重试"
    );
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TunSupport {
    Current,
    CleanupOnly,
    Unsupported,
}

impl TunSupport {
    fn from_version(version: &str) -> Self {
        match version {
            PROTOCOL_VERSION => Self::Current,
            "28" | "29" | "30" => Self::CleanupOnly,
            _ => Self::Unsupported,
        }
    }
}

pub(super) fn tun_support() -> Result<TunSupport> {
    TunManager::active()?.support()
}

pub(crate) fn current_protocol() -> Result<bool> {
    Ok(tun_support()? == TunSupport::Current)
}

pub(super) fn repair_routes() -> Result<()> {
    let manager = TunManager::active()?;
    ensure!(
        manager.support()? != TunSupport::Unsupported,
        "请在「设置 → TUN 后台服务」点击安装后重试清理"
    );
    manager.call(Request::RepairRoutes).map(|_| ())
}

pub(crate) fn refresh_dns() -> Result<()> {
    let manager = TunManager::active()?;
    ensure!(
        manager.support()? != TunSupport::Unsupported,
        "请在「设置 → TUN 后台服务」点击安装后重试清理 DNS 缓存"
    );
    manager.call(Request::RefreshDns).map(|_| ())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperStatus {
    Missing,
    Ready,
    Update,
    Reload,
}

impl HelperStatus {
    fn label(&self) -> &'static str {
        match self {
            Self::Missing => "待安装",
            Self::Ready => "已就绪",
            Self::Update => "待更新",
            Self::Reload => "运行中的 TUN 待更新",
        }
    }
}

pub(crate) fn bundled_status() -> Result<&'static str> {
    let exe = std::env::current_exe()?;
    let Some(bundle) = app_bundle(&exe) else {
        return setup_status();
    };
    let build = output(
        Command::new("/usr/bin/plutil")
            .args(["-extract", "WayloomTUNBuild", "raw", "-o", "-", "--"])
            .arg(bundle.join("Contents/Info.plist")),
    )
    .context("无法读取随包 TUN 服务版本")?;
    Ok(helper_status(Some(build.trim()))?.label())
}

pub fn setup_status() -> Result<&'static str> {
    Ok(helper_status(None)?.label())
}

pub fn helper_status(expected_build: Option<&str>) -> Result<HelperStatus> {
    if Path::new(LEGACY).try_exists()? {
        return Ok(HelperStatus::Update);
    }
    if !is_installed()? {
        return Ok(HelperStatus::Missing);
    }
    if expected_build.is_some() && registration::needs_update()? {
        return Ok(HelperStatus::Update);
    }
    if !current_protocol()? {
        return Ok(HelperStatus::Update);
    }
    if let Some(build) = expected_build {
        let installed = Request::Build.call()?;
        // 回执还包含本机 openssl 的输出前缀，跨 macOS 版本比较时只取两个 SHA-256。
        let hashes = installed
            .split_ascii_whitespace()
            .filter(|part| part.len() == 64 && part.bytes().all(|b| b.is_ascii_hexdigit()));
        if !hashes.eq(build.split_ascii_whitespace()) {
            return Ok(HelperStatus::Update);
        }
        if tun::bundled_loaded()? && !tun::matches_build(&installed)? {
            return Ok(HelperStatus::Reload);
        }
    }
    Ok(HelperStatus::Ready)
}

fn installed_build() -> Result<String> {
    Ok(fs::read_to_string(Path::new(ROOT).join("current/build"))?
        .trim_end()
        .replace('\n', " "))
}

struct ActiveTun {
    config: PathBuf,
    ipv6: bool,
    port: u16,
}

impl ActiveTun {
    fn source(&self) -> PathBuf {
        self.config.with_file_name("snapshot.json")
    }

    // 只替换后台自己管理的源快照。原子换文件也让已排队的换网探测通过 inode 变化失效。
    fn set_company_probe(&self, url: Option<String>, required: bool) -> Result<()> {
        let source = self.source();
        let mut accepted: Snapshot = serde_json::from_reader(File::open(&source)?)?;
        let checks = &mut accepted.profile.tun_checks;
        if let Some(site) = &url {
            crate::validate_latency_url(site)?;
        }
        if required && url.is_some() {
            if !checks.required.iter().any(|name| name == "company") {
                checks.required.push("company".into());
            }
        } else {
            // 清空或改为选测时只撤销本次验收项，个人配置的必测偏好保持不变。
            checks.required.retain(|name| name != "company");
        }
        checks.company_url = url;
        accepted.profile.validate()?;
        crate::private_write(&source, &serde_json::to_vec(&accepted)?)
    }

    fn matches(&self, candidate: &Snapshot) -> Result<bool> {
        let actual: serde_json::Value = serde_json::from_reader(File::open(&self.config)?)?;
        Ok(actual == candidate.tun_kernel().render_with_tun_ipv6(self.ipv6)?)
    }
    fn load() -> Result<Option<Self>> {
        tun::running_config()?.map(Self::from_config).transpose()
    }

    fn from_config(config: PathBuf) -> Result<Self> {
        let runtime: serde_json::Value = serde_json::from_reader(File::open(&config)?)?;
        let inputs = runtime["inbounds"].as_array().context("活动配置缺少入口")?;
        let mixed = inputs
            .iter()
            .find(|i| i["type"] == "mixed" && i["listen"] == "127.0.0.1")
            .context("活动配置缺少本地监听")?;
        let port = mixed["listen_port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .context("本地端口无效")?;
        let addresses = inputs
            .iter()
            .find(|i| i["type"] == "tun")
            .and_then(|i| i["address"].as_array())
            .context("活动配置缺少 TUN 地址")?;
        let ipv6 = addresses
            .iter()
            .any(|a| a.as_str().is_some_and(|s| s.contains(':')));
        Ok(Self { config, ipv6, port })
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NetworkState {
    pub(crate) tun: bool,
    pub(crate) proxy: bool,
}

pub(crate) fn network_state() -> Result<Option<NetworkState>> {
    TunManager::active()?.network_state()
}

pub(crate) fn match_runtime(next: &Snapshot) -> Result<bool> {
    Ok(serde_json::from_str(
        &Request::MatchRuntime(&next.tun_source()).call()?,
    )?)
}

pub(crate) fn replace_with_proxy(next: &Snapshot) -> Result<()> {
    Request::ReplaceWithProxy(&next.tun_source())
        .call()
        .map(|_| ())
}

pub(crate) fn set_system_proxy(enabled: bool) -> Result<()> {
    TunManager::active()?.call(Request::SetSystemProxy(enabled))?;
    Ok(())
}

fn detach_proxy(path: &Path, active: Option<&ActiveTun>) -> Result<()> {
    release::TunProxy::load(path)?.disable(path)?;
    if let Some(a) = active {
        release::ensure_proxy_detached(a.port)?;
    }
    Ok(())
}

fn set_active_proxy(path: &Path, enabled: bool) -> Result<()> {
    let active = ActiveTun::load()?;
    if enabled {
        let port = active.context("TUN 尚未启动")?.port;
        release::TunProxy::load(path)?.enable(path, port)
    } else {
        detach_proxy(path, active.as_ref())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct NetworkCandidate {
    accepted_inode: u64,
    ipv6: bool,
    network: Vec<ipv6::Uplink>,
}

impl NetworkCandidate {
    fn ready(&self, active_ipv6: bool, routes: (bool, bool), reported: Option<&str>) -> bool {
        active_ipv6 == self.ipv6
            && routes.0
            && (!self.ipv6 || routes.1)
            && ipv6::matches_default(&self.network, reported)
    }
}

#[derive(Default)]
struct NetworkRecovery {
    last: Option<Vec<ipv6::Uplink>>,
    pending: Option<(NetworkCandidate, Instant)>,
    attempted: Option<NetworkCandidate>,
}

#[derive(Debug, PartialEq, Eq)]
enum NetworkAction {
    Keep,
    Verify,
    Wait,
    Replace,
}

impl NetworkRecovery {
    fn action(
        &mut self,
        candidate: &NetworkCandidate,
        repair: bool,
        automatic: bool,
        now: Instant,
    ) -> NetworkAction {
        if !repair {
            self.pending = None;
            self.attempted = None;
            let changed = self.last.as_ref().is_some_and(|n| *n != candidate.network);
            self.last = Some(candidate.network.clone());
            return if changed {
                NetworkAction::Verify
            } else {
                NetworkAction::Keep
            };
        }
        if automatic {
            if self.attempted.as_ref() == Some(candidate) {
                return NetworkAction::Keep;
            }
            match &self.pending {
                Some((previous, since)) if previous == candidate => {
                    // 内置 sing-box 在路由事件平息 1 秒后才更新默认网卡。
                    if now.duration_since(*since) < Duration::from_millis(1250) {
                        return NetworkAction::Wait;
                    }
                }
                _ => {
                    // 系统默认路由与内核网卡回调并不同步，给原进程一个短暂的迁移窗口。
                    self.pending = Some((candidate.clone(), now));
                    return NetworkAction::Wait;
                }
            }
        }
        self.pending = None;
        NetworkAction::Replace
    }
}

fn check_tun_site(owner: u32, group: u32, interface: &str, url: &str) -> Result<()> {
    let response = Command::new("/usr/bin/curl")
        .uid(owner)
        .gid(group)
        .env_clear()
        .args([
            "-q",
            "--globoff",
            "--noproxy",
            "*",
            "--proto",
            "=http,https",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "--silent",
            "--output",
            "/dev/null",
            "--write-out",
            "%{http_code} %{remote_ip}",
            "--",
            url,
        ])
        .output()?;
    ensure!(response.status.success(), "curl {}", response.status);
    let output = std::str::from_utf8(&response.stdout)?;
    let (status, peer) = output.split_once(' ').context("缺少探测对端地址")?;
    ensure!(
        (200..400).contains(&status.parse::<u16>()?),
        "HTTP {status}"
    );
    ensure!(
        release::peer_uses_interface(peer.parse()?, interface)?,
        "对端路由未经过 {interface}"
    );
    Ok(())
}

fn verify_handoff(source: &Path, owner: u32, uplink: &ipv6::Uplink) -> Result<()> {
    let file = File::open(source)?;
    let inode = file.metadata()?.ino();
    let snapshot: Snapshot = serde_json::from_reader(file)?;
    let profile = snapshot.profile;
    let targets: Vec<_> = profile
        .tun_checks
        .required_targets(profile.mode)
        .map(|(label, url)| (label, url.to_owned()))
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    let Some(interface) = release::running_tun_interface()? else {
        return Ok(());
    };
    let group: u32 =
        output(Command::new("/usr/bin/id").args(["-g", &owner.to_string()]))?.parse()?;
    let uplink = uplink.clone();
    let source = source.to_owned();
    let log_path = Path::new(tun::CONFIG).with_file_name("service.log");
    // 用普通应用的系统 DNS 和默认路由建立连接，再核对对端是否经由受管 TUN。
    thread::Builder::new()
        .name("tun-handoff-check".into())
        .spawn(move || {
            let still_current = || -> Result<bool> {
                Ok(source.try_exists()?
                    && source.metadata()?.ino() == inode
                    && ipv6::physical_uplinks()?.first() == Some(&uplink)
                    && release::running_tun_interface()?.as_ref() == Some(&interface))
            };
            let check = || -> Result<()> {
                for (label, url) in targets {
                    if !still_current()? {
                        break;
                    }
                    let response = check_tun_site(owner, group, &interface.0, &url);
                    if !still_current()? {
                        break;
                    }
                    if let Err(e) = response {
                        let mut log = fs::OpenOptions::new().append(true).open(&log_path)?;
                        writeln!(
                            log,
                            "Wayloom 切换至 {} 后，{label}的新连接探测未通过：{e:#}",
                            uplink.interface
                        )?;
                    }
                }
                Ok(())
            };
            if let Err(e) = check() {
                eprintln!("核对 TUN 换网探测失败：{e:#}");
            }
        })?;
    Ok(())
}

fn refresh_network(
    owner: u32,
    automatic: bool,
    recovery: &mut NetworkRecovery,
    proxy_path: &Path,
) -> Result<bool> {
    let Some(active) = ActiveTun::load()? else {
        *recovery = NetworkRecovery::default();
        if proxy_path.try_exists()? && !tun::bundled_registered()? {
            release::TunProxy::load(proxy_path)?.disable(proxy_path)?;
        }
        return Ok(false);
    };
    let network = ipv6::physical_uplinks()?;
    if network.is_empty() {
        // 拔线到 Wi-Fi 获得路由期间保留 TUN 和已持有的系统代理租约。
        recovery.pending = None;
        recovery.attempted = None;
        recovery.last = Some(network);
        ensure!(automatic, "正在等待 macOS 的物理网卡取得地址和默认路由");
        return Ok(true);
    }
    let proxy = release::TunProxy::load(proxy_path)?.reconcile(proxy_path, active.port, false);
    let source = active.source();
    if !source.try_exists()? {
        return proxy.map(|_| false);
    }
    let candidate = NetworkCandidate {
        accepted_inode: source.metadata()?.ino(),
        ipv6: ipv6::available()?,
        network,
    };
    let routes = release::route_families(&release::owned_routes()?);
    let reported = service::reported_interface(&active.config)?;
    // 后台完成更新时，活动内核也必须使用同一构建并重新验收。
    let repair = !candidate.ready(active.ipv6, routes, reported.as_deref())
        || ((!automatic || reported.is_none()) && !tun::matches_build(&installed_build()?)?);
    if !repair {
        service::sync_tun_dns()?;
    }
    match recovery.action(&candidate, repair, automatic, Instant::now()) {
        NetworkAction::Keep => {}
        NetworkAction::Verify => verify_handoff(&source, owner, &candidate.network[0])?,
        NetworkAction::Wait => return proxy.map(|_| true),
        NetworkAction::Replace => {
            if automatic && candidate.network != ipv6::physical_uplinks()? {
                return proxy.map(|_| true);
            }
            let snapshot = serde_json::from_reader(File::open(source)?)?;
            if let Err(e) = install_snapshot(owner, "replace", &snapshot, candidate.ipv6) {
                if service::tun_api(TunManager::Bundled, "version").is_ok() {
                    recovery.attempted = Some(candidate);
                }
                if let Err(p) = proxy {
                    return Err(e.context(format!("系统代理迁移也失败（{p:#}）")));
                }
                return Err(e);
            }
            // 候选已通过就绪检查。短暂等待再核对一次，可以接住替换期间的下一次切网。
            recovery.last = Some(candidate.network);
            recovery.attempted = None;
            return proxy.map(|_| automatic);
        }
    }
    proxy.map(|_| false)
}

fn execute(
    request: Request<Snapshot>,
    owner: u32,
    recovery: &mut NetworkRecovery,
) -> Result<String> {
    let root = Path::new(ROOT);
    let receipt = Path::new("/private/var/run/io.wayloom.tun.stop-routes.json");
    let proxy_path = root.join("tun-system-proxy.json");
    let action = match &request {
        Request::Build => return installed_build(),
        Request::ProtocolVersion => return Ok(PROTOCOL_VERSION.into()),
        Request::SetCompanyProbe(url) | Request::SetOptionalCompanyProbe(url) => {
            if let Some(config) = tun::installed_config()? {
                let required = matches!(&request, Request::SetCompanyProbe(_));
                ActiveTun::from_config(config)?.set_company_probe(url.clone(), required)?;
                *recovery = NetworkRecovery::default();
            }
            return Ok(String::new());
        }
        Request::MatchRuntime(candidate) => {
            let Some(active) = ActiveTun::load()? else {
                return Ok("false".into());
            };
            return Ok(active.matches(candidate)?.to_string());
        }
        Request::ReplaceWithProxy(candidate) => {
            let running = tun::bundled_loaded()?;
            let active = tun::installed_config()?
                .map(ActiveTun::from_config)
                .transpose()?;
            let previous = if let Some(a) = &active {
                let s: Snapshot = serde_json::from_reader(
                    File::open(a.source()).context("无法读取已验收的 TUN 配置")?,
                )?;
                Some((s, a.ipv6))
            } else {
                None
            };
            let result = install_snapshot(owner, "replace", candidate, ipv6::available()?)?;
            *recovery = NetworkRecovery::default();
            let proxy = set_active_proxy(&proxy_path, candidate.profile.system_proxy);
            if let Err(err) = proxy {
                if let Some((s, ipv6)) = previous {
                    if s.profile.mixed_port != candidate.profile.mixed_port {
                        detach_proxy(&proxy_path, ActiveTun::load()?.as_ref()).with_context(
                            || format!("设置系统代理失败（{err:#}），释放候选端口也失败"),
                        )?;
                    }
                    install_snapshot(owner, "replace", &s, ipv6).with_context(|| {
                        format!("设置系统代理失败（{err:#}），恢复原 TUN 也失败")
                    })?;
                    if !running {
                        output(&mut job_command(owner, "suspend"))?;
                    }
                }
                return Err(err);
            }
            return Ok(result);
        }
        Request::RefreshNetwork | Request::CheckNetwork => {
            let retry = refresh_network(
                owner,
                matches!(request, Request::CheckNetwork),
                recovery,
                &proxy_path,
            )?;
            return Ok(if retry {
                "pending".into()
            } else {
                String::new()
            });
        }
        Request::NetworkState => {
            let state = ActiveTun::load()?
                .map(|active| -> Result<NetworkState> {
                    let held = release::TunProxy::load(&proxy_path)?;
                    Ok(NetworkState {
                        tun: release::route_families(&release::owned_routes()?).0,
                        proxy: release::effective_proxy(active.port)? || held.migrating()?,
                    })
                })
                .transpose()?;
            return Ok(serde_json::to_string(&state)?);
        }
        Request::SetSystemProxy(enabled) => {
            set_active_proxy(&proxy_path, *enabled)?;
            return Ok(String::new());
        }
        Request::Start(s) | Request::Replace(s) => {
            let action = if matches!(request, Request::Start(_)) {
                "start"
            } else {
                "replace"
            };
            let result = install_snapshot(owner, action, s, ipv6::available()?)?;
            *recovery = NetworkRecovery::default();
            return Ok(result);
        }
        Request::Suspend => "suspend",
        Request::Resume => "resume",
        Request::Stop => "stop",
        Request::RepairRoutes => {
            ensure!(!tun::loaded()?, "TUN 服务仍在运行");
            release::repair_routes(receipt)?;
            return Ok(String::new());
        }
        Request::Logs => "logs",
        Request::RefreshDns => {
            ensure!(!tun::loaded()?, "TUN 仍在运行");
            // 让系统解析器丢弃已失效的 Fake-IP，保留各网络服务原来的 DNS 服务器和搜索域。
            output(Command::new("/usr/bin/killall").args([
                "-HUP",
                "-u",
                "_mdnsresponder",
                "mDNSResponder",
            ]))
            .context("未能刷新 macOS DNS 缓存")?;
            return Ok(String::new());
        }
    };
    if matches!(request, Request::Stop | Request::Suspend) {
        detach_proxy(&proxy_path, ActiveTun::load()?.as_ref())?;
    }
    if matches!(request, Request::Stop | Request::Suspend) && tun::bundled_loaded()? {
        let info = output(Command::new("/bin/launchctl").args(["print", tun::JOB]))?;
        ensure!(tun::belongs_to_app(&info), "TUN 服务归属不符");
        let routes = release::process_routes(&info)?;
        crate::private_write(receipt, &serde_json::to_vec(&routes)?)?;
    }
    let result = output(&mut job_command(owner, action))?;
    if matches!(request, Request::Resume) && receipt.try_exists()? {
        fs::remove_file(receipt)?;
    } else if matches!(request, Request::Stop) && receipt.try_exists()? {
        let saved: Vec<release::Route> = serde_json::from_slice(&fs::read(receipt)?)?;
        if !release::routes()?.iter().any(|r| saved.contains(r)) {
            fs::remove_file(receipt)?;
        }
    }
    Ok(result)
}

fn job_command(owner: u32, action: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/lockf");
    cmd.args([
        "-k",
        "-t",
        "30",
        "/private/var/run/io.wayloom.tun.lock",
        "/bin/sh",
        "-c",
        JOB_SCRIPT,
        "local-proxy-tun",
        action,
    ])
    .arg(owner.to_string());
    cmd
}

fn install_snapshot(owner: u32, action: &str, snapshot: &Snapshot, ipv6: bool) -> Result<String> {
    let root = Path::new(ROOT);
    let release = root.join("current");
    let build = fs::read_to_string(release.join("build"))?;
    let (app_hash, kernel_hash) = build.trim_end().split_once('\n').context("安装摘要缺失")?;
    let mut cmd = job_command(owner, action);
    // 特权端重新校验并生成运行配置。内核、脚本和 plist 全部来自已批准的安装。
    ensure!(snapshot.profile.tun, "后台服务只接受 TUN 配置");
    let snapshot = snapshot.tun_kernel();
    if action == "replace"
        && let Some(old) = ActiveTun::load()?
        && old.port != snapshot.profile.mixed_port
    {
        release::ensure_proxy_detached(old.port)?;
    }
    let data = serde_json::to_vec(&snapshot.render_with_tun_ipv6(ipv6)?)?;
    let mut cfg = tempfile::NamedTempFile::new_in(root)?;
    cfg.write_all(&data)?;
    cfg.as_file().sync_all()?;
    // 每个 slot 保存对应的源配置，换网或开机时能据此重新生成，也能随该 slot 回滚。
    let source = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(source.as_file(), &snapshot)?;
    source.as_file().sync_all()?;
    let cfg_hash = digest(cfg.path())?;
    cmd.arg(release.join("sing-box"))
        .arg(kernel_hash)
        .arg(cfg.path())
        .arg(cfg_hash)
        .arg(TUN_PLIST)
        .arg(release.join("local-proxy"))
        .arg(app_hash)
        .arg("--snapshot")
        .arg(source.path());
    for (label, url) in snapshot
        .profile
        .tun_checks
        .required_targets(snapshot.profile.mode)
    {
        cmd.arg(label).arg(url);
    }
    output(&mut cmd)
}

fn handle(socket: &mut UnixStream, owner: u32, recovery: &mut NetworkRecovery) -> Result<String> {
    let peer = peer_uid(socket)?;
    ensure!(peer == owner || peer == 0, "后台服务属于另一账户");
    let mut bytes = Vec::new();
    socket.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "后台请求超过大小限制");
    execute(serde_json::from_slice(&bytes)?, owner, recovery)
}

pub fn serve() -> Result<()> {
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "后台服务应由系统 launchd 启动"
    );
    let owner = fs::read_to_string(Path::new(ROOT).join("owner"))?
        .trim()
        .parse()?;
    match fs::symlink_metadata(SOCKET) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(SOCKET)?,
        Ok(_) => bail!("后台套接字路径已占用"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(SOCKET)?;
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600))?;
    chown(SOCKET, Some(owner), None)?;
    thread::Builder::new()
        .name("tun-network".into())
        .spawn(|| network_watch::watch(|| Ok(Request::CheckNetwork.call()? == "pending")))?;
    let mut recovery = NetworkRecovery::default();
    loop {
        let (mut socket, _) = match listener.accept() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let reply = handle(&mut socket, owner, &mut recovery).map_err(|e| format!("{e:#}"));
        let _ = serde_json::to_writer(socket, &reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_local_sets_require_tun_transport() -> Result<()> {
        use crate::config::RoutingMode;
        let mut snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "profile": crate::imports::empty_profile()?, "secret":"a".repeat(32)
        }))?;
        let p = &mut snapshot.profile;
        p.tun = true;
        let mut pack = crate::rule_data::test_selection();
        let transport = pack.transport.take();
        p.rule_pack = Some(pack);
        p.routes.system = serde_json::from_str(r#"[{"outbound":"direct","rule_set":["geosite-google"]}]"#)?;
        Request::Start(&snapshot).encode()?;
        snapshot.profile.routes.system.clear();
        snapshot.profile.import_service_rules(serde_json::from_str(r#"[{"outbound":"Other"}]"#)?);
        let dir = tempfile::tempdir()?;
        for mode in [RoutingMode::Global, RoutingMode::Direct] {
            snapshot.profile.mode = mode;
            Request::Replace(&snapshot).encode()?;
            Request::MatchRuntime(&snapshot).encode()?;
            snapshot.render_in(dir.path())?;
        }
        snapshot.profile.mode = RoutingMode::Rule;
        snapshot.profile.rule_pack.as_mut().unwrap().transport = transport;
        let data = Request::ReplaceWithProxy(&snapshot).encode()?;
        let Request::ReplaceWithProxy(sent) = serde_json::from_slice::<Request<Snapshot>>(&data)? else {
            bail!("TUN 请求类型发生变化")
        };
        assert!(sent.profile.rule_pack.unwrap().transport.is_some());
        Ok(())
    }

    #[test]
    fn company_probe_replaces_only_the_accepted_handoff_target() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let active = ActiveTun { config: dir.path().join("runtime.json"), port: 2080, ipv6: false };
        let mut p = crate::imports::empty_profile()?;
        p.tun = true;
        p.tun_checks.required = vec!["company".into(), "public".into()];
        p.tun_checks.company_url = Some("https://a.test/".into());
        let source = active.source();
        let snapshot = serde_json::json!({"profile": p, "secret": "a".repeat(32)});
        fs::write(&source, serde_json::to_vec(&snapshot)?)?;
        let old_file = File::open(&source)?;
        active.set_company_probe(Some("https://b.test/".into()), true)?;
        assert_ne!(old_file.metadata()?.ino(), source.metadata()?.ino());
        let read = || -> Result<Snapshot> { Ok(serde_json::from_reader(File::open(&source)?)?) };
        let updated = read()?;
        assert_eq!(updated.profile.tun_checks.company_url.as_deref(), Some("https://b.test/"));
        assert_eq!(updated.profile.tun_checks.required, p.tun_checks.required);
        assert!(active.set_company_probe(Some("file:///invalid".into()), false).is_err());
        active.set_company_probe(None, true)?;
        let cleared = read()?;
        assert_eq!(cleared.profile.tun_checks.required, ["public"]);
        assert!(cleared.profile.tun_checks.company_url.is_none());
        assert_eq!(cleared.secret, updated.secret);
        cleared.profile.validate()?;
        for host in ["optional-a.test", "optional-b.test"] {
            let url = format!("https://{host}/");
            active.set_company_probe(Some(url.clone()), false)?;
            let checks = read()?.profile.tun_checks;
            assert_eq!(checks.company_url, Some(url));
            assert_eq!(checks.required, ["public"]);
        }
        active.set_company_probe(None, false)?;
        assert!(read()?.profile.tun_checks.company_url.is_none());
        Ok(())
    }

    #[test]
    fn a_silent_manager_cannot_hold_the_stop_caller_after_receiving_its_request() -> Result<()> {
        let (client, mut server) = UnixStream::pair()?;
        let start = Instant::now();
        let error = Request::Stop
            .send(client, Duration::from_millis(80))
            .unwrap_err();
        let error = error
            .downcast_ref::<serde_json::Error>()
            .unwrap()
            .io_error_kind();
        assert!(matches!(
            error,
            Some(std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
        ));
        assert!(start.elapsed() < Duration::from_secs(5));
        let mut request = String::new();
        server.read_to_string(&mut request)?;
        assert_eq!(request, r#""stop""#);
        Ok(())
    }

    #[test]
    fn accepted_tun_runtime_distinguishes_password_rotation_from_subscription_time() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let active = ActiveTun {
            config: dir.path().join("runtime.json"),
            port: 2080,
            ipv6: false,
        };
        let mut p = crate::imports::empty_profile()?;
        p.tun = true;
        p.nodes = serde_json::from_value(
            serde_json::json!([{"tag":"work","protocol":"http","username":"u",
            "server":"proxy.test","port":443,"options":{"tls":true}}]),
        )?;
        p.subscription = Some(serde_json::from_value(
            serde_json::json!({"id":"feed","updated":1,"nodes":["work"],"groups":[]}),
        )?);
        let mut next = Snapshot {
            profile: p,
            secret: "0123456789abcdef0123456789abcdef".into(),
            password_revisions: Default::default(),
            passwords: std::collections::BTreeMap::from([("work".into(), "first".into())]),
        };
        let accepted = next.tun_kernel().render_with_tun_ipv6(false)?;
        crate::private_write(&active.config, &serde_json::to_vec(&accepted)?)?;
        next.profile.subscription.as_mut().unwrap().updated += 1;
        assert!(active.matches(&next)?);
        next.passwords.insert("work".into(), "second".into());
        assert!(!active.matches(&next)?);
        let mut rollback = next.clone();
        rollback.recover_runtime_passwords(&accepted)?;
        assert!(active.matches(&rollback)?);
        next.profile.nodes.clear();
        next.passwords.clear();
        assert!(!active.matches(&next)?);
        Ok(())
    }

    fn candidate(name: &str, index: u32) -> NetworkCandidate {
        let service = "Addresses : <array> {\n 0 : 192.0.2.7\n}";
        let uplink =
            ipv6::Uplink::from_service("IPv4", name, index, "service", "192.0.2.1", service)
                .unwrap();
        NetworkCandidate {
            accepted_inode: 81,
            ipv6: false,
            network: vec![uplink],
        }
    }

    #[test]
    fn same_family_handoff_reuses_a_migrated_kernel_and_repairs_a_stuck_one() {
        use NetworkAction::*;
        let wired = candidate("en8", 15);
        let wifi = candidate("en0", 8);
        let mut recovery = NetworkRecovery::default();
        let t = Instant::now();
        assert!(wired.ready(false, (true, false), Some("en8 15")));
        assert_eq!(recovery.action(&wired, false, true, t), Keep);
        assert!(!wifi.ready(false, (true, false), Some("en8 15")));
        assert_eq!(recovery.action(&wifi, true, true, t), Wait);
        assert!(wifi.ready(false, (true, false), Some("en0 8")));
        assert_eq!(recovery.action(&wifi, false, true, t), Verify);
        assert_eq!(recovery.action(&wifi, false, true, t), Keep);
        assert!(!wifi.ready(false, (false, false), Some("en0 8")));
        assert!(!wifi.ready(false, (true, false), Some("en0 5")));
        assert!(!wifi.ready(false, (true, false), None));
        assert_eq!(recovery.action(&wired, true, true, t), Wait);
        let later = t + Duration::from_secs(1);
        assert_eq!(recovery.action(&wifi, true, true, later), Wait);
        assert_eq!(
            recovery.action(&wifi, true, true, later + Duration::from_secs(1)),
            Wait
        );
        assert_eq!(
            recovery.action(&wifi, true, true, later + Duration::from_millis(1500)),
            Replace
        );
    }

    #[test]
    fn retries_a_failed_family_only_on_a_new_network_config_or_explicit_request() {
        use NetworkAction::*;
        let wifi = candidate("en0", 8);
        let mut recovery = NetworkRecovery {
            attempted: Some(wifi.clone()),
            ..Default::default()
        };
        let now = Instant::now();
        assert_eq!(recovery.action(&wifi, true, true, now), Keep);
        assert_eq!(
            recovery.action(&candidate("en8", 15), true, true, now),
            Wait
        );
        assert_eq!(
            recovery.action(
                &NetworkCandidate {
                    accepted_inode: 82,
                    ..wifi.clone()
                },
                true,
                true,
                now
            ),
            Wait
        );
        let dual = NetworkCandidate {
            ipv6: true,
            ..wifi.clone()
        };
        assert!(!dual.ready(false, (true, true), Some("en0 8")));
        assert!(!dual.ready(true, (true, false), Some("en0 8")));
        assert_eq!(recovery.action(&dual, true, true, now), Wait);
        assert_eq!(recovery.action(&wifi, true, false, now), Replace);
    }

    #[test]
    fn legacy_manager_keeps_cleanup_until_handoff() -> Result<()> {
        use TunManager::{Bundled, Legacy};
        assert_eq!(TunManager::during_migration(true, false)?, Legacy);
        assert_eq!(TunManager::during_migration(false, false)?, Legacy);
        assert_eq!(TunManager::during_migration(false, true)?, Bundled);
        assert!(TunManager::during_migration(true, true).is_err());
        Ok(())
    }

    #[test]
    fn manager_accepts_only_the_fixed_protocol() {
        assert_eq!(TunSupport::from_version("28"), TunSupport::CleanupOnly);
        assert_eq!(TunSupport::from_version("29"), TunSupport::CleanupOnly);
        assert_eq!(TunSupport::from_version("30"), TunSupport::CleanupOnly);
        assert_eq!(
            TunSupport::from_version(PROTOCOL_VERSION),
            TunSupport::Current
        );
        assert_eq!(TunSupport::from_version("unknown"), TunSupport::Unsupported);
        assert!(matches!(
            serde_json::from_str::<Request<Snapshot>>(r#""logs""#),
            Ok(Request::Logs)
        ));
        for request in [
            r#"{"logs":"/tmp/log"}"#,
            r#"{"start":{"runtime":{}}}"#,
            r#""install""#,
        ] {
            assert!(serde_json::from_str::<Request<Snapshot>>(request).is_err());
        }
    }

    #[test]
    fn authenticates_the_socket_peer_before_reading() -> Result<()> {
        let (_client, mut server) = UnixStream::pair()?;
        let uid = unsafe { libc::geteuid() };
        assert_eq!(peer_uid(&server)?, uid);
        if uid != 0 {
            assert_eq!(
                handle(&mut server, 0, &mut NetworkRecovery::default())
                    .unwrap_err()
                    .to_string(),
                "后台服务属于另一账户"
            );
        }
        Ok(())
    }
}
