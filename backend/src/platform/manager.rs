use super::{
    ipv6,
    macos::{job_loaded, kernel, output},
    release, tun,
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
        },
    },
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

const ROOT: &str = "/private/var/db/io.localproxy.manager";
const SOCKET: &str = "/private/var/run/io.localproxy.manager.sock";
const INSTALLED: &str = "/Library/LaunchDaemons/io.localproxy.manager.plist";
const MANAGER_PLIST: &str = include_str!("../../../launchd/io.localproxy.manager.plist");
const TUN_PLIST: &str = include_str!("../../../launchd/io.localproxy.singbox-tun.plist");
const JOB_SCRIPT: &str = concat!(
    include_str!("../../../scripts/sing-box-job.sh"),
    "\n",
    include_str!("../../../scripts/sing-box-tun.sh")
);
const LIMIT: u64 = 8 << 20;
const PROTOCOL_VERSION: &str = "18";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request<T> {
    Build,
    ProtocolVersion,
    Start(T),
    Replace(T),
    MatchRuntime(T),
    ReplaceWithProxy { candidate: T, legacy: Option<T> },
    RefreshNetwork,
    CheckNetwork,
    NetworkState,
    SetSystemProxy(bool),
    AdoptSystemProxy { service: String, port: u16 },
    Suspend,
    Resume,
    Stop,
    RepairRoutes,
    RefreshDns,
    Logs,
    LegacyStop,
    LegacyLogs,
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

impl Request<&Snapshot> {
    pub(super) fn call(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() as u64 <= LIMIT, "TUN 配置超过大小限制");
        let mut socket = UnixStream::connect(SOCKET).context("专用后台服务未连接")?;
        ensure!(peer_uid(&socket)? == 0, "后台服务身份异常");
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        // 包括候选 TUN 的就绪、最多四条业务探测和原配置恢复。
        socket.set_read_timeout(Some(Duration::from_secs(240)))?;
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
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args([
        "-e",
        include_str!("../../../scripts/sing-box-admin.applescript"),
        "--",
        include_str!("../../../scripts/sing-box-manager.sh"),
        "local-proxy-manager",
        action,
    ])
    .arg(unsafe { libc::getuid() }.to_string());
    if action != "uninstall" {
        let controller = std::env::current_exe()?;
        let kernel = kernel()?.canonicalize()?;
        let (app_hash, kernel_hash) = (digest(&controller)?, digest(&kernel)?);
        if Request::Build
            .call()
            .is_ok_and(|build| build == format!("{app_hash} {kernel_hash}"))
        {
            return Ok(());
        }
        cmd.arg(controller)
            .arg(app_hash)
            .arg(kernel)
            .arg(kernel_hash)
            .arg(MANAGER_PLIST);
    }
    output(&mut cmd)?;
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
    match helper_status(None)? {
        HelperStatus::Missing => return Ok(false),
        HelperStatus::Incompatible => bail!("TUN 服务协议不兼容，请检查 Wayloom 版本"),
        _ => installer("update")?,
    }
    Ok(true)
}

pub(super) fn is_installed() -> Result<bool> {
    Ok(Path::new(INSTALLED).try_exists()?)
}

pub fn uninstall() -> Result<()> {
    if is_installed()? {
        installer("uninstall")?;
    }
    Ok(())
}

pub(crate) fn ensure_installed() -> Result<()> {
    ensure!(
        is_installed()?,
        "请先在「本地代理」安装 TUN 后台，或运行 make sing-box install-helper"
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

pub(crate) fn prepare_tun() -> Result<()> {
    ensure_installed()?;
    // 只有显式安装或升级才请求授权，普通启停只通过已批准的套接字执行。
    ensure!(
        supports_current_tun().context("请在「本地代理」检查 TUN 后台")?,
        "请在「本地代理」更新 TUN 后台后应用配置"
    );
    Ok(())
}

pub(crate) fn supports_current_tun() -> Result<bool> {
    Ok(is_installed()? && Request::ProtocolVersion.call()? == PROTOCOL_VERSION)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DnsCleanup {
    UpdateHelper,
    Refresh,
    RefreshOrResume,
}

impl DnsCleanup {
    fn for_version(version: &str) -> Self {
        match version {
            PROTOCOL_VERSION => Self::RefreshOrResume,
            "10" | "11" | "12" | "13" | "14" | "15" | "16" | "17" => Self::Refresh,
            _ => Self::UpdateHelper,
        }
    }
}

pub(crate) fn dns_cleanup() -> Result<DnsCleanup> {
    if !is_installed()? {
        return Ok(DnsCleanup::UpdateHelper);
    }
    Ok(DnsCleanup::for_version(&Request::ProtocolVersion.call()?))
}

pub(crate) fn supports_network_control() -> Result<bool> {
    // 旧后台仍负责已接管的路由和系统代理，升级前也要能释放它们。
    Ok(is_installed()?
        && matches!(
            Request::ProtocolVersion.call()?.as_str(),
            "13" | "14" | "15" | "16" | "17" | PROTOCOL_VERSION
        ))
}

pub(crate) fn legacy_kernel_sets_proxy() -> Result<bool> {
    Ok(matches!(
        Request::ProtocolVersion.call()?.as_str(),
        "8" | "9" | "10" | "11"
    ))
}

pub(crate) fn adopt_proxy(service: &str, port: u16) -> Result<()> {
    ensure_installed()?;
    ensure!(
        supports_network_control()?,
        "请在「本地代理」更新 TUN 后台以接管系统代理"
    );
    Request::AdoptSystemProxy {
        service: service.into(),
        port,
    }
    .call()?;
    Ok(())
}

pub(super) fn repair_routes(suspended: bool) -> Result<()> {
    let version = Request::ProtocolVersion.call()?;
    ensure!(
        matches!(
            version.as_str(),
            "11" | "12" | "13" | "14" | "15" | "16" | "17" | PROTOCOL_VERSION
        ) || (version == "10" && !suspended),
        "请在「本地代理」更新 TUN 后台后重试清理"
    );
    Request::RepairRoutes.call().map(|_| ())
}

pub(crate) fn refresh_dns() -> Result<()> {
    ensure!(
        dns_cleanup()? != DnsCleanup::UpdateHelper,
        "TUN 已退出，请在「本地代理」更新 TUN 后台后重试清理 DNS 缓存"
    );
    Request::RefreshDns.call().map(|_| ())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperStatus {
    Missing,
    Ready,
    Update,
    Reload,
    Incompatible,
}

impl HelperStatus {
    fn label(&self) -> &'static str {
        match self {
            Self::Missing => "待安装",
            Self::Ready => "已就绪",
            Self::Update => "可更新（支持按域名返回真实 IP）",
            Self::Reload => "运行中的 TUN 待更新",
            Self::Incompatible => "版本不匹配",
        }
    }
}

pub fn setup_status() -> Result<&'static str> {
    Ok(helper_status(None)?.label())
}

pub fn helper_status(expected_build: Option<&str>) -> Result<HelperStatus> {
    if !is_installed()? {
        return Ok(HelperStatus::Missing);
    }
    let version = Request::ProtocolVersion.call()?;
    match version.as_str() {
        PROTOCOL_VERSION => {}
        "8" | "9" | "10" | "11" | "12" | "13" | "14" | "15" | "16" | "17" => {
            return Ok(HelperStatus::Update);
        }
        _ => return Ok(HelperStatus::Incompatible),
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
        if tun::loaded()? && !tun::matches_build(&installed)? {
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
    native_proxy: bool,
}

impl ActiveTun {
    fn source(&self) -> PathBuf {
        self.config.with_file_name("snapshot.json")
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
        Ok(Self {
            config,
            ipv6,
            port,
            native_proxy: mixed["set_system_proxy"] == true,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NetworkState {
    pub(crate) tun: bool,
    pub(crate) proxy: bool,
}

pub(crate) fn network_state() -> Result<Option<NetworkState>> {
    Ok(serde_json::from_str(&Request::NetworkState.call()?)?)
}

pub(crate) fn match_runtime(next: &Snapshot) -> Result<(bool, bool)> {
    Ok(serde_json::from_str(&Request::MatchRuntime(next).call()?)?)
}

pub(crate) fn replace_with_proxy(next: &Snapshot, legacy: Option<&Snapshot>) -> Result<()> {
    Request::ReplaceWithProxy {
        candidate: next,
        legacy,
    }
    .call()?;
    Ok(())
}

pub(crate) fn set_system_proxy(enabled: bool) -> Result<()> {
    Request::SetSystemProxy(enabled).call()?;
    Ok(())
}

fn detach_proxy(path: &Path, active: Option<&ActiveTun>) -> Result<()> {
    release::TunProxy::load(path)?.disable(path)?;
    if let Some(a) = active {
        if a.native_proxy {
            // 更早的 sing-box 自己设置系统代理，使用已安装配置中的端口完成交接。
            release::NetworkRelease::capture(false, Some(a.port), false)?.release_proxy()?;
        }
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

#[derive(PartialEq, Eq)]
struct NetworkCandidate {
    accepted_inode: u64,
    ipv6: bool,
    network: Vec<String>,
}

impl NetworkCandidate {
    fn should_try(&self, failed: Option<&Self>, automatic: bool) -> bool {
        !automatic || failed != Some(self)
    }
}

fn refresh_network(
    owner: u32,
    automatic: bool,
    failed: &mut Option<NetworkCandidate>,
    proxy_path: &Path,
) -> Result<()> {
    let Some(active) = ActiveTun::load()? else {
        *failed = None;
        if proxy_path.try_exists()? && !tun::registered()? {
            release::TunProxy::load(proxy_path)?.disable(proxy_path)?;
        }
        return Ok(());
    };
    let proxy = release::TunProxy::load(proxy_path)?.reconcile(proxy_path, active.port, false);
    let source = active.config.with_file_name("snapshot.json");
    if source.try_exists()? {
        let ipv6 = ipv6::available()?;
        let needs_repair = !automatic && {
            let (v4, v6) = release::route_families(&release::owned_routes()?);
            !v4 || (ipv6 && !v6) || !tun::matches_build(&installed_build()?)?
        };
        if ipv6 != active.ipv6 || needs_repair {
            let candidate = NetworkCandidate {
                accepted_inode: source.metadata()?.ino(),
                ipv6,
                network: ipv6::network_identity()?,
            };
            if candidate.should_try(failed.as_ref(), automatic) {
                let snapshot = serde_json::from_reader(File::open(source)?)?;
                if let Err(e) = install_snapshot(owner, "replace", &snapshot, ipv6) {
                    if super::service::tun_api("version").is_ok() {
                        *failed = Some(candidate);
                    }
                    if let Err(p) = proxy {
                        return Err(e.context(format!("系统代理迁移也失败（{p:#}）")));
                    }
                    return Err(e);
                }
                *failed = None;
            }
        } else {
            *failed = None;
        }
    }
    proxy
}

fn execute(
    request: Request<Snapshot>,
    owner: u32,
    failed: &mut Option<NetworkCandidate>,
) -> Result<String> {
    let root = Path::new(ROOT);
    let receipt = Path::new("/private/var/run/io.localproxy.singbox-tun.stop-routes.json");
    let proxy_path = root.join("tun-system-proxy.json");
    let action = match &request {
        Request::Build => return installed_build(),
        Request::ProtocolVersion => return Ok(PROTOCOL_VERSION.into()),
        Request::MatchRuntime(candidate) => {
            let Some(active) = ActiveTun::load()? else {
                return Ok("[false,false]".into());
            };
            return Ok(serde_json::to_string(&(
                active.matches(candidate)?,
                active.source().try_exists()?,
            ))?);
        }
        Request::ReplaceWithProxy { candidate, legacy } => {
            let running = tun::loaded()?;
            let active = tun::installed_config()?
                .map(ActiveTun::from_config)
                .transpose()?;
            let previous = if let Some(a) = &active {
                let s = if a.source().try_exists()? {
                    serde_json::from_reader(File::open(a.source())?)?
                } else {
                    let mut s = legacy.clone().context("缺少旧版 TUN 配置")?;
                    let runtime: serde_json::Value =
                        serde_json::from_reader(File::open(&a.config)?)?;
                    s.recover_runtime_passwords(&runtime)?;
                    ensure!(
                        s.tun_kernel().render_with_tun_ipv6(a.ipv6)? == runtime,
                        "旧 TUN 的运行配置与回滚来源不一致，请停止旧 TUN 后再启动"
                    );
                    s
                };
                Some((s, a.ipv6))
            } else {
                None
            };
            let result = install_snapshot(owner, "replace", candidate, ipv6::available()?)?;
            *failed = None;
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
            refresh_network(
                owner,
                matches!(request, Request::CheckNetwork),
                failed,
                &proxy_path,
            )?;
            return Ok(String::new());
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
        Request::AdoptSystemProxy { service, port } => {
            let active =
                ActiveTun::load()?.context("请先确认旧版系统代理设置，后台尚无活动 TUN")?;
            ensure!(active.port == *port, "旧租约端口与活动 TUN 不符");
            release::TunProxy::load(&proxy_path)?.adopt(&proxy_path, service.clone(), *port)?;
            return Ok(String::new());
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
            *failed = None;
            return Ok(result);
        }
        Request::Suspend => "suspend",
        Request::Resume => "resume",
        Request::Stop => "stop",
        Request::RepairRoutes => {
            ensure!(!job_loaded(tun::JOB)?, "TUN 服务仍在运行");
            release::repair_routes(receipt)?;
            return Ok(String::new());
        }
        Request::Logs => "logs",
        Request::LegacyStop => "legacy-stop",
        Request::LegacyLogs => "legacy-logs",
        Request::RefreshDns => {
            ensure!(
                !job_loaded(tun::JOB)? && !job_loaded("system/io.localproxy.tun")?,
                "TUN 仍在运行"
            );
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
    if matches!(request, Request::Stop | Request::Suspend) && job_loaded(tun::JOB)? {
        let info = output(Command::new("/bin/launchctl").args(["print", tun::JOB]))?;
        let program = info
            .lines()
            .find_map(|l| l.trim().strip_prefix("program = "));
        ensure!(
            program.is_some_and(|p| Path::new(p)
                .parent()
                .is_some_and(|dir| tun::managed_config(&dir.join("runtime.json")))),
            "TUN 服务路径不符"
        );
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
        "/private/var/run/io.localproxy.singbox-tun.lock",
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

fn handle(
    socket: &mut UnixStream,
    owner: u32,
    failed: &mut Option<NetworkCandidate>,
) -> Result<String> {
    let peer = peer_uid(socket)?;
    ensure!(peer == owner || peer == 0, "后台服务属于另一账户");
    let mut bytes = Vec::new();
    socket.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "后台请求超过大小限制");
    execute(serde_json::from_slice(&bytes)?, owner, failed)
}

fn watch_network() {
    unsafe extern "C" {
        fn notify_register_check(name: *const libc::c_char, token: *mut libc::c_int) -> u32;
        fn notify_check(token: libc::c_int, changed: *mut libc::c_int) -> u32;
    }
    // Darwin 网络变更通知只用于唤起复查；丢失通知或从睡眠恢复也会定期核对。
    let mut token = 0;
    let registered = unsafe {
        notify_register_check(
            c"com.apple.system.config.network_change".as_ptr(),
            &mut token,
        ) == 0
    };
    let mut last = None;
    loop {
        thread::sleep(Duration::from_secs(3));
        let mut changed = 0;
        let notified =
            registered && unsafe { notify_check(token, &mut changed) == 0 } && changed != 0;
        if !notified && last.is_some_and(|t: Instant| t.elapsed() < Duration::from_secs(60)) {
            continue;
        }
        last = Some(Instant::now());
        if let Err(error) = Request::CheckNetwork.call() {
            eprintln!("按网络变化更新 TUN 失败：{error:#}");
            thread::sleep(Duration::from_secs(30));
        }
    }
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
        .spawn(watch_network)?;
    let mut failed = None;
    loop {
        let (mut socket, _) = match listener.accept() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let reply = handle(&mut socket, owner, &mut failed).map_err(|e| format!("{e:#}"));
        let _ = serde_json::to_writer(socket, &reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_tun_runtime_distinguishes_password_rotation_from_subscription_time() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let active = ActiveTun {
            config: dir.path().join("runtime.json"),
            port: 2080,
            ipv6: false,
            native_proxy: false,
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

    #[test]
    fn cleanup_checks_the_operation_supported_by_the_installed_helper() {
        assert_eq!(DnsCleanup::for_version("9"), DnsCleanup::UpdateHelper);
        for version in ["10", "11", "12", "13", "14", "15", "16", "17"] {
            assert_eq!(DnsCleanup::for_version(version), DnsCleanup::Refresh);
        }
        assert_eq!(
            DnsCleanup::for_version(PROTOCOL_VERSION),
            DnsCleanup::RefreshOrResume
        );
    }

    #[test]
    fn retries_a_failed_family_only_on_a_new_network_config_or_explicit_request() {
        let candidate = |network: &str, accepted_inode, ipv6| NetworkCandidate {
            accepted_inode,
            ipv6,
            network: vec![network.into()],
        };
        let failed = candidate("Wi-Fi", 81, false);
        assert!(!candidate("Wi-Fi", 81, false).should_try(Some(&failed), true));
        assert!(candidate("Ethernet", 81, false).should_try(Some(&failed), true));
        assert!(candidate("Wi-Fi", 82, false).should_try(Some(&failed), true));
        assert!(candidate("Wi-Fi", 81, true).should_try(Some(&failed), true));
        assert!(failed.should_try(Some(&failed), false));
    }

    #[test]
    fn manager_accepts_only_the_fixed_protocol() {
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
                handle(&mut server, 0, &mut None).unwrap_err().to_string(),
                "后台服务属于另一账户"
            );
        }
        Ok(())
    }
}
