use super::{Controller, macos};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs::{File, Permissions},
    io::{ErrorKind, Read, Seek},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const DEFAULT_URL: &str = "http://cp.cloudflare.com/generate_204";
const TIMEOUT: Duration = Duration::from_secs(10);

// curl 负责 HTTP、证书验证和连接复用，内核只按选中的出口拨一条 TCP 连接。
struct ProbeChild(Child);

impl Drop for ProbeChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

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

fn dial_address(url: &str) -> Result<String> {
    let (scheme, rest) = url.split_once("://").context("延迟测试需要 HTTP(S) 地址")?;
    let port = match scheme {
        "http" => 80,
        "https" => 443,
        _ => bail!("延迟测试需要 HTTP(S) 地址"),
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    ensure!(
        !host.is_empty()
            && !host.contains('@')
            && !host.starts_with(':')
            && !url.contains('\\')
            && !url.chars().any(|c| c.is_control() || c.is_whitespace()),
        "延迟测试需要无凭据的 HTTP(S) 地址"
    );
    if let Some(literal) = host.strip_prefix('[') {
        let (ip, suffix) = literal.split_once(']').context("无效的 IPv6 地址")?;
        ip.parse::<std::net::Ipv6Addr>()
            .context("无效的 IPv6 地址")?;
        if suffix.is_empty() {
            return Ok(format!("{host}:{port}"));
        }
        suffix
            .strip_prefix(':')
            .context("无效的地址端口")?
            .parse::<u16>()
            .context("无效的地址端口")?;
    } else if let Some((name, explicit)) = host.split_once(':') {
        ensure!(!name.is_empty(), "缺少测试主机名");
        explicit.parse::<u16>().context("无效的地址端口")?;
    } else {
        return Ok(format!("{host}:{port}"));
    }
    Ok(host.to_owned())
}

struct Transfer {
    status: u16,
    connections: u32,
    seconds: f64,
    exit: i32,
}

impl Transfer {
    fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split_ascii_whitespace();
        let t = Self {
            status: fields.next()?.parse().ok()?,
            connections: fields.next()?.parse().ok()?,
            seconds: fields.next()?.parse().ok()?,
            exit: fields.next()?.parse().ok()?,
        };
        (t.seconds.is_finite() && t.seconds >= 0.0).then_some(t)
    }

    fn received_headers(&self) -> bool {
        self.exit == 0 && (100..600).contains(&self.status)
    }
}

fn latency_result(timings: &str, diagnostics: &str) -> Result<(u64, bool)> {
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
    let (elapsed, reused) = if second.received_headers() {
        (second.seconds, second.connections == 0)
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
        (first.seconds, false)
    } else {
        bail!(
            "第二次 HEAD 未收到有效响应（curl {}）：{}",
            second.exit,
            diagnostics.lines().last().unwrap_or("HTTP 请求失败")
        );
    };
    Ok((((elapsed * 1000.0) as u64).max(1), reused))
}

impl Controller {
    pub fn latency_test(&self, tag: &str, target: Option<&str>) -> Result<Value> {
        let url = target.unwrap_or(DEFAULT_URL);
        let address = dial_address(url)?;
        let cfg = self.speed_test_config(tag)?;
        // 使用短路径的私有 Unix 套接字，避免系统 TMPDIR 超过 sockaddr_un 的长度。
        let dir = tempfile::Builder::new()
            .prefix("wayloom-delay-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let mut config = tempfile::tempfile()?;
        serde_json::to_writer(&config, &cfg)?;
        config.rewind()?;
        let socket = dir.path().join("http");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let mut timings = tempfile::tempfile()?;
        let mut log = tempfile::tempfile()?;
        let mut client = ProbeChild(
            Command::new("/usr/bin/curl")
                .args([
                    "-q",
                    "--silent",
                    "--show-error",
                    "--verbose",
                    "--globoff",
                    "--noproxy",
                    "*",
                    "--proto",
                    "=http,https",
                    "--http1.1",
                    "--head",
                    "--fail-early",
                    "--max-time",
                    "10",
                    "--unix-socket",
                ])
                .arg(&socket)
                .args([
                    "--write-out",
                    "%{http_code} %{num_connects} %{time_total} %{exitcode}\\n",
                    "--output",
                    "/dev/null",
                    "--url",
                    url,
                    "--output",
                    "/dev/null",
                    "--url",
                    url,
                ])
                .stdin(Stdio::null())
                .stdout(timings.try_clone()?)
                .stderr(log.try_clone()?)
                .spawn()?,
        );
        let mut listener = Some(listener);
        let mut dialer = None;
        let deadline = Instant::now() + TIMEOUT;
        while client.0.try_wait()?.is_none() {
            ensure!(Instant::now() < deadline, "出口 {tag} 的延迟测试超过 10 秒");
            if let Some(ref waiting) = listener {
                match waiting.accept() {
                    Ok((stream, _)) => {
                        dialer = Some(connect_outbound(&config, tag, &address, stream, &log)?);
                        // 只接受这一条连接，目标提前断开时不能把新建连接记成复用结果。
                        listener = None;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                    Err(e) => return Err(e.into()),
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        drop(dialer);
        let mut metrics = String::new();
        timings.rewind()?;
        timings.read_to_string(&mut metrics)?;
        let mut diagnostics = Vec::new();
        log.rewind()?;
        log.read_to_end(&mut diagnostics)?;
        let (delay, reused) = latency_result(&metrics, &String::from_utf8_lossy(&diagnostics))
            .with_context(|| format!("出口 {tag} 延迟测试失败"))?;
        Ok(json!({"node":tag,"delay_ms":delay,"reused":reused}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn dials_the_authority_of_the_http_request() -> Result<()> {
        assert_eq!(dial_address(DEFAULT_URL)?, "cp.cloudflare.com:80");
        assert_eq!(dial_address("https://[::1]/status")?, "[::1]:443");
        assert_eq!(
            dial_address("https://example.org:8443/?x=1")?,
            "example.org:8443"
        );
        assert!(dial_address("https://foo@bar/").is_err());
        assert!(dial_address("file:///tmp/").is_err());
        Ok(())
    }
}
