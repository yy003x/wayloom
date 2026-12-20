use super::Controller;
#[cfg(not(windows))]
use super::macos;
#[cfg(windows)]
#[path = "../platform/windows/latency.rs"]
mod windows;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
#[cfg(not(windows))]
use std::{
    fs::Permissions,
    io::ErrorKind,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
};
#[cfg(windows)]
use windows::via_outbound;

const DEFAULT_URL: &str = "http://cp.cloudflare.com/generate_204";
const TIMEOUT: Duration = Duration::from_secs(10);
const CURL_METRICS: &str = concat!(
    "%{http_code} %{num_connects} %{time_total} %{exitcode} ",
    "local=%{local_ip} %{local_port} peer=%{remote_ip} %{remote_port}\\n"
);

// curl 负责 HTTP、证书验证和连接复用，内核只按选中的出口拨一条 TCP 连接。
struct ProbeChild(Child);

impl Drop for ProbeChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(not(windows))]
fn connect_outbound(
    config: &File,
    tag: &str,
    address: &str,
    stream: UnixStream,
    log: &File,
) -> Result<ProbeChild> {
    let fd = config.as_raw_fd();
    let mut command = Command::new(macos::kernel()?);
    command
        .args(["tools", "connect", "--disable-color", "-c"])
        .arg(format!("/dev/fd/{fd}"))
        .args(["--outbound", tag, "--", address])
        .stdin(OwnedFd::from(stream.try_clone()?))
        .stdout(OwnedFd::from(stream))
        .stderr(log.try_clone()?);
    // 标准输入输出传输网络数据，含凭据的匿名配置只将文件描述符交给这个子进程。
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(ProbeChild(command.spawn()?))
}

use super::dial_address;

#[derive(Serialize)]
struct Transfer {
    status: u16,
    connections: u32,
    seconds: f64,
    exit: i32,
    local_ip: Option<String>,
    local_port: Option<u16>,
    remote_ip: Option<String>,
    remote_port: Option<u16>,
}

impl Transfer {
    fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split_ascii_whitespace();
        let t = Self {
            status: fields.next()?.parse().ok()?,
            connections: fields.next()?.parse().ok()?,
            seconds: fields.next()?.parse().ok()?,
            exit: fields.next()?.parse().ok()?,
            local_ip: fields
                .next()
                .and_then(|s| s.strip_prefix("local="))
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            local_port: fields.next().and_then(|s| s.parse().ok()),
            remote_ip: fields
                .next()
                .and_then(|s| s.strip_prefix("peer="))
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            remote_port: fields.next().and_then(|s| s.parse().ok()),
        };
        (t.seconds.is_finite() && t.seconds >= 0.0).then_some(t)
    }

    fn received_headers(&self) -> bool {
        self.exit == 0 && (100..600).contains(&self.status)
    }
}

fn measured_transfer(timings: &str, diagnostics: &str) -> Result<Transfer> {
    let mut lines = timings.lines().map(Transfer::parse);
    let first = lines
        .next()
        .flatten()
        .filter(Transfer::received_headers)
        .with_context(|| {
            diagnostics
                .lines()
                .find(|s| s.contains("FATAL"))
                .or_else(|| diagnostics.lines().last())
                .unwrap_or("测速目标未返回响应头")
                .to_owned()
        })?;
    let second = lines.next().flatten().context("缺少第二次请求的测量结果")?;
    ensure!(second.exit != 28, "等待第二次响应超时");
    if second.received_headers() {
        Ok(second)
    } else if second.exit == 7
        && second.status == 0
        && second.connections == 0
        && diagnostics
            .lines()
            .filter(|line| line.starts_with("> HEAD "))
            .count()
            == 1
    {
        // 私有监听只接受一次。第二个 HEAD 发出前就需要重连，才用已成功的首次请求计时。
        Ok(first)
    } else {
        bail!(
            "第二次 HEAD 未收到有效响应（curl {}）：{}",
            second.exit,
            diagnostics.lines().last().unwrap_or("HTTP 请求失败")
        )
    }
}

fn head_requests(url: &str) -> Result<Command> {
    head_requests_with_auth(url, None)
}

fn head_requests_with_auth(url: &str, proxy_user: Option<&str>) -> Result<Command> {
    let mut input = crate::layout::tempfile()?;
    if let Some(user) = proxy_user {
        writeln!(input, "proxy-user = {}", serde_json::to_string(user)?)?;
    }
    // 自定义网址可能带查询参数，只把内容通过匿名文件交给 curl。
    let quoted = serde_json::to_string(url)?;
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    for _ in 0..2 {
        writeln!(input, "output = \"{sink}\"\nurl = {quoted}")?;
    }
    input.rewind()?;
    let mut curl = Command::new(crate::desktop::curl()?);
    // 给快连接的出口采样留出时间，curl 的单次传输计时排除两次 HEAD 之间的间隔。
    curl.args([
        "-q",
        "--silent",
        "--show-error",
        "--verbose",
        "--globoff",
        "--proto",
        "=http,https",
        "--http1.1",
        "--head",
        "--fail-early",
        "--max-time",
        "10",
        "--rate",
        "5/s",
        "--write-out",
        CURL_METRICS,
        "--config",
        "-",
    ])
    .stdin(input);
    Ok(curl)
}

fn measure(mut curl: Command, mut connect: impl FnMut(&File) -> Result<()>) -> Result<Transfer> {
    let mut timings = crate::layout::tempfile()?;
    let mut log = crate::layout::tempfile()?;
    let mut client = ProbeChild(
        curl.stdout(timings.try_clone()?)
            .stderr(log.try_clone()?)
            .spawn()?,
    );
    let deadline = Instant::now() + TIMEOUT;
    while client.0.try_wait()?.is_none() {
        ensure!(Instant::now() < deadline, "延迟测试超过 10 秒");
        connect(&log)?;
        thread::sleep(Duration::from_millis(10));
    }
    let mut metrics = String::new();
    timings.rewind()?;
    timings.read_to_string(&mut metrics)?;
    let mut diagnostics = Vec::new();
    log.rewind()?;
    log.read_to_end(&mut diagnostics)?;
    measured_transfer(&metrics, &String::from_utf8_lossy(&diagnostics))
}

#[cfg(not(windows))]
fn via_outbound(cfg: Value, tag: &str, url: &str) -> Result<Transfer> {
    let address = dial_address(url)?;
    // 子进程需要按路径连接套接字，放在缓存外的运行目录。
    let dir = tempfile::Builder::new()
        .prefix("d-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(crate::layout::work_dir(&crate::layout::home()?)?)?;
    let mut config = crate::layout::tempfile()?;
    serde_json::to_writer(&config, &cfg)?;
    config.rewind()?;
    let mut socket = dir.path().join("http");
    // 超出 Darwin 的地址长度时只借用一个短链接，套接字本身仍留在 run。
    let _alias = if socket.as_os_str().as_encoded_bytes().len() >= 104 {
        let alias = tempfile::Builder::new()
            .prefix("wl-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        std::os::unix::fs::symlink(dir.path(), alias.path().join("d"))?;
        socket = alias.path().join("d/http");
        Some(alias)
    } else {
        None
    };
    let listener = UnixListener::bind(&socket)?;
    listener.set_nonblocking(true)?;
    let mut listener = Some(listener);
    let mut dialer = None;
    let mut curl = head_requests(url)?;
    curl.args(["--noproxy", "*", "--unix-socket"]).arg(&socket);
    measure(curl, |log| {
        if let Some(ref waiting) = listener {
            match waiting.accept() {
                Ok((stream, _)) => {
                    dialer = Some(connect_outbound(&config, tag, &address, stream, log)?);
                    // 只接受这一条连接，目标提前断开时不能把新建连接记成复用结果。
                    listener = None;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })
    .with_context(|| format!("出口 {tag} 延迟测试失败"))
}

impl Transfer {
    fn latency(&self) -> (u64, bool) {
        (
            ((self.seconds * 1000.0) as u64).max(1),
            self.connections == 0,
        )
    }
}

impl Controller {
    pub fn latency_test(&self, tag: &str, target: Option<&str>) -> Result<Value> {
        Self::measure_latency(self.speed_test_config(tag)?, tag, target)
    }

    pub(crate) fn measure_latency(config: Value, tag: &str, target: Option<&str>) -> Result<Value> {
        let transfer = via_outbound(config, tag, target.unwrap_or(DEFAULT_URL))?;
        let (delay, reused) = transfer.latency();
        Ok(json!({"node":tag,"delay_ms":delay,"reused":reused,"http_status":transfer.status}))
    }

    pub fn website_latency(&self, inlet: &str, url: &str) -> Result<Value> {
        let transfer = if inlet == "direct" {
            #[cfg(not(windows))]
            let iface = crate::platform::ipv6::primary_physical_interface()?;
            #[cfg(windows)]
            let iface = self
                .physical_interfaces()?
                .into_iter()
                .next()
                .context("没有可用的物理网卡")?;
            // 域名解析与数据连接同时绑定系统当前物理出口，避免被正在运行的 TUN 再次分流。
            via_outbound(
                json!({
                    "log":{"level":"error"},
                    "dns":{"servers":[{"type":"local","tag":"uplink","prefer_go":crate::config::PROBE_DNS_PREFER_GO,"bind_interface":iface}]},
                    "route":{"default_interface":iface,"default_domain_resolver":"uplink"},
                    "outbounds":[{"type":"direct","tag":"direct","bind_interface":iface,"domain_resolver":"uplink"}]
                }),
                "direct",
                url,
            )?
        } else {
            dial_address(url)?;
            let mut curl = head_requests(url)?;
            if inlet == "tun" {
                curl.args(["--noproxy", "*"]);
            } else {
                let port: u16 = inlet.parse().context("未知的网站延迟测试入口")?;
                ensure!(port != 0, "本地代理端口无效");
                curl.args([
                    "--noproxy",
                    "",
                    "--proxy",
                    &format!("socks5h://127.0.0.1:{port}"),
                ]);
            }
            measure(curl, |_| Ok(()))?
        };
        let (delay, reused) = transfer.latency();
        Ok(json!({"delay_ms":delay,"reused":reused,"transfer":transfer}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latency_result(timings: &str, diagnostics: &str) -> Result<(u64, bool)> {
        Ok(measured_transfer(timings, diagnostics)?.latency())
    }

    #[test]
    fn times_only_the_reused_head_and_identifies_a_cold_fallback() -> Result<()> {
        assert_eq!(
            latency_result("204 1 0.337 0\n204 0 0.092 0\n", "")?,
            (92, true)
        );
        assert_eq!(
            latency_result("204 1 0.337 0\n000 0 0.010 7\n", "> HEAD / HTTP/1.1")?,
            (337, false)
        );
        assert!(
            latency_result(
                "204 1 0.337 0\n000 0 0.010 7\n",
                "> HEAD / HTTP/1.1\n> HEAD / HTTP/1.1\n"
            )
            .is_err()
        );
        assert_eq!(
            latency_result("204 1 0.337 0\n204 1 0.230 0\n", "")?,
            (230, false)
        );
        for code in [1, 8, 52, 56] {
            assert!(latency_result(&format!("204 1 0.337 0\n000 0 0.010 {code}\n"), "").is_err());
        }
        assert!(latency_result("000 0 0.1 7\n", "不能连接").is_err());
        assert!(latency_result("204 1 0.337 0\n000 0 9.9 28\n", "").is_err());
        Ok(())
    }

    #[test]
    fn reports_the_status_and_socket_of_the_timed_request() -> Result<()> {
        let first = "200 1 0.800 0 local=192.0.2.2 32000 peer=192.0.2.12 443";
        let next = "403 1 0.300 0 local=192.0.2.2 32123 peer=192.0.2.13 443";
        let sample = measured_transfer(&format!("{first}\n{next}"), "")?;
        assert_eq!(sample.latency(), (300, false));
        assert_eq!(sample.status, 403);
        assert_eq!(sample.local_port, Some(32123));
        assert_eq!(sample.remote_ip.as_deref(), Some("192.0.2.13"));
        let fallback = measured_transfer(
            &format!("{first}\n000 0 0.001 7 local= 0 peer= 0"),
            "> HEAD / HTTP/1.1",
        )?;
        assert_eq!(fallback.latency(), (800, false));
        assert_eq!(fallback.local_port, Some(32000));
        Ok(())
    }

    #[test]
    fn dials_the_authority_of_the_http_request() -> Result<()> {
        assert_eq!(dial_address(DEFAULT_URL)?, "cp.cloudflare.com:80");
        assert_eq!(dial_address("https://[::1]/status")?, "[::1]:443");
        assert_eq!(
            dial_address("https://example.org:8443/?x=1")?,
            "example.org:8443"
        );
        for invalid in [
            "example.org/robots.txt",
            "https://",
            "https://foo@bar/",
            "https://example.org:65536/",
            "http://[broken]/",
            "file:///tmp/",
        ] {
            assert!(crate::validate_latency_url(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }
}
