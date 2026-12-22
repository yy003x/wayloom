use super::{
    macos::{SystemProxy, guard_network, output, system_proxy},
    manager::TunManager,
    selector_dns, tun,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, Write},
    net::TcpStream,
    os::{
        fd::OwnedFd,
        unix::{
            fs::{FileTypeExt, PermissionsExt, chown},
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

pub fn run_mixed(kernel: &Path, config: &Path, work: &Path) -> Result<()> {
    ensure!(
        unsafe { libc::geteuid() } != 0,
        "mixed 应由用户登录会话启动"
    );
    let home = crate::layout::home()?;
    let root = home.join(".wayloom");
    let expected = root.join("run/sing-box");
    ensure!(
        work == expected || work == root.join("cache/sing-box"),
        "mixed 工作目录应为 {}",
        expected.display()
    );
    if work != expected {
        crate::layout::open(&home)?;
    }
    let work = crate::layout::kernel_dir(&root)?;
    super::storage::private_dir(&work)?;
    std::env::set_current_dir(&work)?;
    run(kernel, config)
}

// launchd 直接跟踪 exec 后的内核 PID。每次自动恢复也先检查当前的网络归属。
pub fn run(kernel: &Path, config: &Path) -> Result<()> {
    let mut cfg: Value = serde_json::from_reader(File::open(config)?)?;
    let dynamic = selector_dns::needed(&cfg);
    let managed = tun::managed_config(config);
    if managed {
        // 异常退出可能留下旧文件，PID 再次分配时必须等待本次启动的内核回报。
        let old = interface_path(config, std::process::id());
        if old.try_exists()? {
            fs::remove_file(old)?;
        }
    }
    let (reader, writer) = std::io::pipe()?;
    let mut logger = Command::new(std::env::current_exe()?);
    logger.arg("service-log").stdin(reader);
    if dynamic || managed {
        logger.arg(config);
    }
    if dynamic {
        logger.stdout(Stdio::piped());
    }
    let mut logger = logger.spawn()?;
    let mut log = File::from(OwnedFd::from(writer));
    let mut launch = || -> Result<()> {
        // 开机和进程恢复都读取已验收的配置。地址族变化由后台另建候选并验收。
        let inbounds = cfg["inbounds"]
            .as_array()
            .context("运行配置缺少 inbounds")?;
        guard_network(
            inbounds.iter().any(|v| v["type"] == "tun"),
            inbounds.iter().any(|v| v["set_system_proxy"] == true),
        )?;
        if managed {
            // root 内核的连接归属由同身份进程核对，用户只通过受保护的本机套接字查询。
            Command::new(std::env::current_exe()?)
                .arg("service-api")
                .arg(config)
                .stderr(Stdio::from(log.try_clone()?))
                .spawn()?;
        }
        let mut command = Command::new(kernel);
        command.args(["run", "--disable-color", "-c"]);
        if dynamic {
            let mut line = String::new();
            BufReader::new(logger.stdout.take().context("缺少 DNS 监听地址")?)
                .read_line(&mut line)?;
            let ports: selector_dns::Ports =
                serde_json::from_str(&line).context("无法启动出口组 DNS")?;
            ports.configure(&mut cfg)?;
            let mut input = tempfile::tempfile()?;
            serde_json::to_writer(&input, &cfg)?;
            input.rewind()?;
            command.arg("/dev/stdin").stdin(input);
        } else {
            command.arg(config);
        }
        Err(command
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log.try_clone()?))
            .exec()
            .into())
    };
    if let Err(e) = launch() {
        writeln!(log, "{e:#}")?;
        return Err(e);
    }
    Ok(())
}

pub fn collect_configured_log(config: &Path) -> Result<()> {
    let cfg: Value = serde_json::from_reader(File::open(config)?)?;
    if selector_dns::needed(&cfg) {
        selector_dns::start(&cfg, config)?;
    }
    // 启动器 exec 为 sing-box，父 PID 在整个内核运行期间保持不变。
    let mut uplink = tun::managed_config(config)
        .then(|| InterfaceLog::new(config, unsafe { libc::getppid() } as u32));
    write_log(
        &mut std::io::stdin().lock(),
        Path::new("."),
        uplink.as_mut(),
    )
}

pub fn collect_log(input: &mut impl Read, dir: &Path) -> Result<()> {
    write_log(input, dir, None)
}

fn write_log(
    input: &mut impl Read,
    dir: &Path,
    mut uplink: Option<&mut InterfaceLog>,
) -> Result<()> {
    const LIMIT: u64 = 4 << 20;
    let path = dir.join("service.log");
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let mut size = file.metadata()?.len();
    let mut buf = [0; 8192];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        if let Some(uplink) = uplink.as_deref_mut()
            && let Err(e) = uplink.observe(&buf[..n])
        {
            writeln!(file, "Wayloom 记录 TUN 默认网卡失败：{e:#}")?;
        }
        if size + n as u64 > LIMIT {
            fs::rename(&path, dir.join("service.previous.log"))?;
            file = File::create(&path)?;
            size = 0;
        }
        file.write_all(&buf[..n])?;
        size += n as u64;
    }
}

fn interface_path(config: &Path, pid: u32) -> PathBuf {
    config.with_file_name(format!("default-interface-{pid}"))
}

// 仅保存当前内核报告的出口。按 PID 隔离，普通流量日志轮转或旧进程退出都不会覆盖新值。
struct InterfaceLog {
    path: PathBuf,
    line: Vec<u8>,
}

impl InterfaceLog {
    fn new(config: &Path, pid: u32) -> Self {
        Self {
            path: interface_path(config, pid),
            line: Vec::new(),
        }
    }

    fn observe(&mut self, bytes: &[u8]) -> Result<()> {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            let take = part.len().min(256 - self.line.len());
            self.line.extend_from_slice(&part[..take]);
            if part.ends_with(b"\n") {
                let interface = self.line.strip_suffix(b"\n").and_then(kernel_interface);
                self.line.clear();
                if let Some(value) = interface {
                    crate::private_write(&self.path, value.as_bytes())?;
                }
            }
        }
        Ok(())
    }
}

impl Drop for InterfaceLog {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn kernel_interface(line: &[u8]) -> Option<String> {
    // 日志格式由安装包中的内核固定，只识别 network 组件自身的消息。
    let line = std::str::from_utf8(line).ok()?.trim_end();
    let mut fields = line.splitn(4, ' ');
    let (zone, date, time, message) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if zone.len() != 5 || date.len() != 10 || time.len() != 8 {
        return None;
    }
    if message == "ERROR network: missing default interface" {
        return Some(String::new());
    }
    let value = message.strip_prefix("INFO network: updated default interface ")?;
    let (name, index) = value.split_once(", index ")?;
    let index: u32 = index.split(',').next()?.parse().ok()?;
    Some(format!("{name} {index}"))
}

pub(super) fn reported_interface(config: &Path) -> Result<Option<String>> {
    let Some(pid) = job_pid(tun::JOB)? else {
        return Ok(None);
    };
    match fs::read_to_string(interface_path(config, pid)) {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn job_pid(job: &str) -> Result<Option<u32>> {
    let job_info = output(Command::new("/bin/launchctl").args(["print", job]))?;
    Ok(job_info
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = "))
        .map(str::parse)
        .transpose()?)
}

pub(crate) fn api(job: &str, port: u16, secret: &str, endpoint: &str) -> Result<Value> {
    let pid = job_pid(job)?.context("受管服务没有运行中的 PID")?;
    api_for_pid(pid, port, secret, endpoint)
}

pub(crate) fn api_for_pid(pid: u32, port: u16, secret: &str, endpoint: &str) -> Result<Value> {
    let socket = TcpStream::connect(("127.0.0.1", port))?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    // 只查询受管 PID 打开的连接。先发无凭据的请求行，让内核完成 accept。
    let mut socket = socket;
    write!(socket, "GET /{endpoint} HTTP/1.0\r\n")?;
    ensure_peer(pid, &socket)?;
    write!(
        socket,
        "Host: 127.0.0.1:{port}\r\nAuthorization: Bearer {secret}\r\nConnection: close\r\n\r\n"
    )?;
    let mut data = Vec::new();
    socket.read_to_end(&mut data)?;
    let split = data
        .windows(4)
        .position(|p| p == b"\r\n\r\n")
        .context("控制响应缺少 HTTP 头")?;
    ensure!(
        data.starts_with(b"HTTP/1.0 200 ") || data.starts_with(b"HTTP/1.1 200 "),
        "控制请求失败"
    );
    Ok(serde_json::from_slice(&data[split + 4..])?)
}

#[cfg(target_os = "macos")]
pub(super) fn ensure_peer(pid: u32, socket: &TcpStream) -> Result<()> {
    unsafe extern "C" {
        fn wayloom_has_tcp_peer(pid: libc::pid_t, local: u16, remote: u16) -> libc::c_int;
    }
    let (peer, local) = (socket.peer_addr()?, socket.local_addr()?);
    ensure!(
        peer.ip() == std::net::Ipv4Addr::LOCALHOST && local.ip() == std::net::Ipv4Addr::LOCALHOST,
        "控制连接必须使用本机回环地址"
    );
    // TCP 握手可能早于服务端 accept，等待该连接实际出现在目标 PID 的描述符表中。
    let deadline = std::time::Instant::now() + Duration::from_millis(150);
    loop {
        match unsafe { wayloom_has_tcp_peer(pid.try_into()?, peer.port(), local.port()) } {
            1 => return Ok(()),
            n if n < 0 => {
                return Err(std::io::Error::from_raw_os_error(-n))
                    .context("无法查询受管进程的套接字");
            }
            _ if std::time::Instant::now() >= deadline => anyhow::bail!("控制连接不属于受管服务"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn ensure_peer(pid: u32, socket: &TcpStream) -> Result<()> {
    let peer = format!("n{}->{}", socket.peer_addr()?, socket.local_addr()?);
    let sockets = output(Command::new("/usr/sbin/lsof").args([
        "-nP",
        "-a",
        "-p",
        &pid.to_string(),
        "-iTCP",
        "-sTCP:ESTABLISHED",
        "-Fn",
    ]))
    .context("无法确认受管服务已接受控制连接")?;
    ensure!(
        sockets.lines().any(|line| line == peer),
        "控制连接不属于受管服务"
    );
    Ok(())
}

fn config_api(job: &str, config: &Path, endpoint: &str) -> Result<Value> {
    let cfg: Value = serde_json::from_reader(File::open(config)?)?;
    let api_cfg = &cfg["experimental"]["clash_api"];
    let port = api_cfg["external_controller"]
        .as_str()
        .and_then(|v| v.strip_prefix("127.0.0.1:"))
        .context("控制端口必须绑定回环地址")?
        .parse()?;
    api(
        job,
        port,
        api_cfg["secret"].as_str().context("缺少控制令牌")?,
        endpoint,
    )
}

pub fn check_route_coverage(ipv6: bool) -> Result<()> {
    let (v4, v6) = super::release::route_families(&super::release::owned_routes()?);
    ensure!(v4 && (!ipv6 || v6), "TUN 公网路由覆盖不完整");
    Ok(())
}

pub fn ready(job: &str, config: &Path) -> Result<()> {
    let response = if job == tun::JOB {
        let response = tun_api(TunManager::Bundled, "version")?;
        // 候选 TUN 与系统代理同时启用时，两者都生效才允许替换开机启动项。
        let cfg: Value = serde_json::from_reader(File::open(config)?)?;
        let inbounds = cfg["inbounds"].as_array().context("缺少入站配置")?;
        if let Some(tun) = inbounds.iter().find(|v| v["type"] == "tun") {
            let expects_v6 = tun["address"]
                .as_array()
                .context("配置缺少 TUN 地址")?
                .iter()
                .any(|ip| ip.as_str().is_some_and(|ip| ip.contains(':')));
            let (v4, v6) = super::release::route_families(&super::release::owned_routes()?);
            ensure!(v4 && (!expects_v6 || v6), "请求的 TUN 公网路由尚未就绪");
            let uplinks = super::ipv6::physical_uplinks()?;
            let reported = reported_interface(config)?;
            ensure!(
                super::ipv6::matches_default(&uplinks, reported.as_deref()),
                "TUN 内核尚未切换到系统当前的物理出口"
            );
            sync_tun_dns()?;
        }
        if let Some(inbound) = inbounds.iter().find(|v| v["set_system_proxy"] == true) {
            let port: u16 = inbound["listen_port"]
                .as_u64()
                .context("缺少系统代理端口")?
                .try_into()?;
            ensure!(
                system_proxy(port)? == SystemProxy::Active,
                "macOS 系统代理尚未指向本机端口 {port}"
            );
        }
        response
    } else {
        config_api(job, config, "version")?
    };
    ensure!(response["version"].is_string(), "内核未返回版本");
    Ok(())
}

const TUN_SOCKET: &str = "/private/var/run/io.wayloom.tun.sock";

pub(super) fn sync_tun_dns() -> Result<()> {
    tun_api(TunManager::Bundled, "dns")?;
    super::dns::check_default()
}

pub fn serve_tun_api(config: &Path) -> Result<()> {
    ensure!(tun::managed_config(config), "未知的系统 TUN 配置路径");
    let uid = fs::read_to_string(Path::new(tun::CONFIG).with_file_name("owner"))?
        .trim()
        .parse()?;
    if let Ok(meta) = fs::symlink_metadata(TUN_SOCKET) {
        ensure!(meta.file_type().is_socket(), "系统控制套接字路径已占用");
        fs::remove_file(TUN_SOCKET)?;
    }
    let listener = UnixListener::bind(TUN_SOCKET)?;
    fs::set_permissions(TUN_SOCKET, fs::Permissions::from_mode(0o600))?;
    chown(TUN_SOCKET, Some(uid), None)?;
    let mut dns = super::dns::TunDns::default();
    for stream in listener.incoming() {
        let mut stream = stream?;
        stream.set_read_timeout(Some(Duration::from_secs(1)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut op = [0];
        if stream.read_exact(&mut op).is_err() {
            continue;
        }
        let endpoint = match op[0] {
            b'v' | b'd' => "version",
            b'c' => "connections",
            b'p' => "proxies",
            _ => continue,
        };
        let reply = config_api(tun::JOB, config, endpoint)
            .and_then(|mut value| {
                if op[0] == b'v' && value.is_object() {
                    value["wayloom_proxies"] = Value::Bool(true);
                }
                if op[0] == b'd' {
                    dns.publish()?;
                }
                Ok(value)
            })
            .map_err(|e| format!("{e:#}"));
        let _ = serde_json::to_writer(&mut stream, &reply);
    }
    Ok(())
}

pub(super) fn tun_api(manager: TunManager, endpoint: &str) -> Result<Value> {
    let op = match endpoint {
        "version" => b'v',
        "dns" => b'd',
        "connections" => b'c',
        "proxies" => b'p',
        _ => anyhow::bail!("未知的 TUN 查询"),
    };
    let mut stream = UnixStream::connect(match manager {
        TunManager::Bundled => TUN_SOCKET,
        TunManager::Legacy => "/private/var/run/io.localproxy.singbox-tun.sock",
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    stream.write_all(&[op])?;
    let reply: Result<Value, String> = serde_json::from_reader(stream)?;
    reply.map_err(anyhow::Error::msg)
}

pub(crate) use crate::diagnostics::outbound_chain;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_check_requires_an_established_socket_owned_by_the_expected_process() -> Result<()> {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        let (accepted, _) = listener.accept()?;
        ensure_peer(std::process::id(), &client)?;
        ensure_peer(std::process::id(), &accepted)?;
        assert!(ensure_peer(unsafe { libc::getppid() } as u32, &client).is_err());
        Ok(())
    }

    #[test]
    fn keeps_only_the_running_kernels_last_interface_across_log_chunks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cfg = dir.path().join("runtime.json");
        let t = "+0800 2026-12-08 12:34:56 ";
        let mut old = InterfaceLog::new(&cfg, 101);
        let mut current = InterfaceLog::new(&cfg, 102);
        let update = format!("{t}INFO network: updated default interface en0, index 8\n");
        old.observe(
            format!("{t}INFO network: updated default interface en8, index 15\n").as_bytes(),
        )?;
        for part in update.as_bytes().chunks(7) {
            current.observe(part)?;
        }
        current.observe(
            format!(
                "{t}INFO [1234] outbound/direct: network: updated default interface en8, index 15\n"
            )
            .as_bytes(),
        )?;
        drop(old);
        assert_eq!(fs::read_to_string(&current.path)?, "en0 8");
        current.observe(format!("{t}ERROR network: missing default interface\n").as_bytes())?;
        assert_eq!(fs::read_to_string(&current.path)?, "");
        Ok(())
    }

    #[test]
    fn rotates_a_continuous_stream_before_exit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let size = 4 << 20;
        collect_log(&mut std::io::repeat(42).take(2 * size + 1), dir.path())?;
        assert_eq!(
            fs::metadata(dir.path().join("service.previous.log"))?.len(),
            size
        );
        assert_eq!(fs::read(dir.path().join("service.log"))?, [42]);
        Ok(())
    }
}
