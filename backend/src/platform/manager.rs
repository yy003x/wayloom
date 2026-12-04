use super::{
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
            fs::{FileTypeExt, PermissionsExt, chown},
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    process::Command,
    thread,
    time::Duration,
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
const PROTOCOL_VERSION: &str = "11";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request<T> {
    Build,
    ProtocolVersion,
    Start(T),
    Replace(T),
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
    if action == "install" {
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
        "请先在 App 概览设置 TUN 后台，或运行 make sing-box install-helper"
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
        matches!(
            Request::ProtocolVersion
                .call()
                .context("请在 App 概览检查 TUN 后台")?
                .as_str(),
            "8" | "9" | "10" | PROTOCOL_VERSION
        ),
        "TUN 后台版本不匹配，请在 App 概览设置后台，或运行 make sing-box install-helper"
    );
    Ok(())
}

pub(super) fn repair_routes(suspended: bool) -> Result<()> {
    let version = Request::ProtocolVersion.call()?;
    ensure!(
        version == PROTOCOL_VERSION || (version == "10" && !suspended),
        "请在概览更新 TUN 后台后重试清理"
    );
    Request::RepairRoutes.call().map(|_| ())
}

pub(crate) fn refresh_dns() -> Result<()> {
    ensure!(
        matches!(
            Request::ProtocolVersion.call()?.as_str(),
            "10" | PROTOCOL_VERSION
        ),
        "TUN 已退出，请在概览更新 TUN 后台后重试清理 DNS 缓存"
    );
    Request::RefreshDns.call().map(|_| ())
}

pub fn setup_status() -> Result<&'static str> {
    if !is_installed()? {
        return Ok("待安装");
    }
    let version = Request::ProtocolVersion.call()?;
    Ok(if version == PROTOCOL_VERSION {
        "已就绪"
    } else if version == "10" {
        "可更新（支持切换 mixed 时清理残留路由）"
    } else if matches!(version.as_str(), "8" | "9") {
        "可更新（支持清理路由和 DNS 缓存）"
    } else {
        "版本不匹配"
    })
}

fn execute(request: Request<Snapshot>, owner: u32) -> Result<String> {
    let root = Path::new(ROOT);
    let release = root.join("current");
    let build = fs::read_to_string(release.join("build"))?;
    let (app_hash, kernel_hash) = build.trim_end().split_once('\n').context("安装摘要缺失")?;
    let receipt = Path::new("/private/var/run/io.localproxy.singbox-tun.stop-routes.json");
    let action = match &request {
        Request::Build => return Ok(format!("{app_hash} {kernel_hash}")),
        Request::ProtocolVersion => return Ok(PROTOCOL_VERSION.into()),
        Request::Start(_) => "start",
        Request::Replace(_) => "replace",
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
    // 特权端重新校验并生成运行配置。内核、脚本和 plist 全部来自已批准的安装。
    if let Request::Start(snapshot) | Request::Replace(snapshot) = request {
        ensure!(snapshot.profile.tun, "后台服务只接受 TUN 配置");
        let data = serde_json::to_vec(&snapshot.render()?)?;
        let mut cfg = tempfile::NamedTempFile::new_in(root)?;
        cfg.write_all(&data)?;
        cfg.as_file().sync_all()?;
        let cfg_hash = digest(cfg.path())?;
        cmd.arg(release.join("sing-box"))
            .arg(kernel_hash)
            .arg(cfg.path())
            .arg(cfg_hash)
            .arg(TUN_PLIST)
            .arg(release.join("local-proxy"))
            .arg(app_hash);
        for (label, url) in snapshot.profile.tun_checks.targets(snapshot.profile.mode) {
            cmd.arg(label).arg(url);
        }
        return output(&mut cmd);
    }
    let result = output(&mut cmd)?;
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

fn handle(socket: &mut UnixStream, owner: u32) -> Result<String> {
    let peer = peer_uid(socket)?;
    ensure!(peer == owner || peer == 0, "后台服务属于另一账户");
    let mut bytes = Vec::new();
    socket.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "后台请求超过大小限制");
    execute(serde_json::from_slice(&bytes)?, owner)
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
    loop {
        let (mut socket, _) = match listener.accept() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let reply = handle(&mut socket, owner).map_err(|e| format!("{e:#}"));
        let _ = serde_json::to_writer(socket, &reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                handle(&mut server, 0).unwrap_err().to_string(),
                "后台服务属于另一账户"
            );
        }
        Ok(())
    }
}
