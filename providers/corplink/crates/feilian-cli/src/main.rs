//! 飞连客户端（只运行在 Docker 容器中）：登录授权 → 获取 WireGuard 配置 → 在容器网络命名空间
//! 内建立隧道 → 对外提供 SOCKS5。任何不可恢复的状态都以退出进程结束，由 Docker 的
//! `restart: unless-stopped` 重建，而不是在进程内带病运行。例外是需要人工处理的登录失败
//! （凭据被拒绝、需要额外验证、登录配置错误）：自动重试可能锁定账号，进程停住等待重建。
//!
//! `feilian-cli --check` 走同样的流程做一次端到端验收：强制重新登录、建立隧道，
//! 经隧道访问 `FEILIAN_PROBE_URLS` 中的公司地址，上报断开后以退出码给出结论。

use std::env;
use std::future::Future;
use std::io;
use std::process::exit;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use feilian_control::auth_web::{AuthWeb, Metrics};
use feilian_control::config::{Config, State};
use feilian_control::login::{Login, NeedsAttention};
use feilian_control::session::Session;
use feilian_control::vpn::{Protocol, Vpn};
use feilian_control::api;
use feilian_socks5::{connect_with_retry, Options, RetryPolicy, Server, Target};
use feilian_tunnel::{handshake, Dialer, Settings, Transport, Tunnel};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket};
use url::{Host, Position, Url};

mod health;

const DEFAULT_CONFIG: &str = "/data/config.json";
const DEFAULT_AUTH_LISTEN: &str = "0.0.0.0:18080";
const DEFAULT_SOCKS_LISTEN: &str = "0.0.0.0:1080";
/// 退出前通知服务端断开的时限，避免拖延 Docker 重启。
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// `--check` 中单个公司地址的总时限（建连重试最长约 27 秒）。
const PROBE_TIMEOUT: Duration = Duration::from_secs(40);

/// 开机或网络切换后，解析可能晚于容器启动。启动时在进程内按短间隔等待控制域名可解析，
/// 不把暂时的解析失败放大为“退出、至少等待 30 秒、再由 Docker 重启”。
const DNS_WAIT: Duration = Duration::from_secs(120);
const DNS_RETRY: Duration = Duration::from_secs(2);

const EXIT_ERROR: i32 = 1;
const EXIT_TIMEDOUT: i32 = 110;

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,hickory_proto=warn,hickory_resolver=warn,hickory_net=warn,netlink_proto=warn",
    ))
    .init();
    log::info!("running {}@{}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    let code = match run().await {
        Ok(code) => code,
        Err(e) => {
            log::error!("{e:#}");
            if !env::args().any(|a| a == "--check") {
                log::warn!("连接失败，至少等待 30 秒再由 Docker 重试");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {},
                    _ = wait_for_shutdown_signal() => {},
                }
            }
            EXIT_ERROR
        }
    };
    log::info!("reach exit");
    exit(code)
}

/// 命令行：`feilian-cli [--check] [config.json]`。返回是否为端到端验收与配置路径。
fn args() -> Result<(bool, String)> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let check = args.first().is_some_and(|a| a == "--check");
    if check {
        args.remove(0);
    }
    match args.as_slice() {
        [] => Ok((check, DEFAULT_CONFIG.to_string())),
        [a] if !a.starts_with('-') => Ok((check, a.clone())),
        _ => Err(anyhow!("用法：feilian-cli [--check] [config.json]（默认 {DEFAULT_CONFIG}）")),
    }
}

async fn container_listener(address: &str) -> Result<TcpListener> {
    let addr = tokio::net::lookup_host(address).await?.next().context("监听地址未解析")?;
    let socket = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    // 即使目的地址属于容器的 eth0，也只允许从发布端口所在网卡进入。
    let interface = if addr.ip().is_loopback() { b"lo".as_slice() } else { b"eth0".as_slice() };
    socket2::SockRef::from(&socket).bind_device(Some(interface)).context("绑定容器监听网卡")?;
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    Ok(socket.listen(128)?)
}

async fn run() -> Result<i32> {
    let (check, path) = args()?;
    let urls = health::urls(&env::var("FEILIAN_PROBE_URLS").unwrap_or_default())?;
    let mut conf = Config::load(path).context("加载配置")?;
    let name = conf.interface().to_string();
    let socks_listen = conf.socks5_listen.clone().unwrap_or_else(|| DEFAULT_SOCKS_LISTEN.to_string());
    let credentials = conf
        .socks5_username
        .clone()
        .filter(|u| !u.is_empty())
        .map(|user| (user, conf.socks5_password.clone().unwrap_or_default()));
    let private_key = conf.private_key()?;
    let auth_listen = env::var("CORPLINK_AUTH_LISTEN").unwrap_or_else(|_| DEFAULT_AUTH_LISTEN.to_string());
    let auth_web = AuthWeb::from_listener(container_listener(&auth_listen).await?)?;

    let control = conf.server.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| api::MATCH_URL.to_string());
    tokio::select! {
        _ = wait_for_dns(&control) => {},
        _ = wait_for_shutdown_signal() => return Ok(0),
    }
    let needs_server = conf.server.as_deref().is_none_or(str::is_empty);
    let company = if needs_server || conf.directory_gateway_tls == Some(true) {
        let company = api::lookup_company(&conf.company_name).await?;
        if needs_server {
            company.save_initial_portal(&mut conf)?;
        }
        Some(company)
    } else {
        None
    };
    let connected = async {
        let login = Login::from_env(&conf.company_name, conf.other.get("wayloom_password_id"))?;
        let password = matches!(login, Login::Password(_));
        if check || password {
            // 账号密码模式每次启动都重新登录，不沿用已有登录态（包括切换前的 TPS 登录态）；
            // 验收的也是无人值守登录本身。
            conf.state = Some(State::Init);
        }
        let mut session = Session::new(conf, auth_web.clone(), login)?;
        if let Some(company) = company {
            session.use_directory(&company)?;
        }
        let vpn = session.connect().await?;
        anyhow::Ok((session, vpn, password))
    };
    let (mut session, vpn, password) = match connected.await {
        Err(e) if !check && e.is::<NeedsAttention>() => {
            log::error!("{e:#}");
            log::error!("已停止自动重试；修正后在宿主机执行 make corplink stop 和 make corplink start");
            auth_web.failed();
            wait_for_shutdown_signal().await;
            return Ok(0);
        }
        other => other?,
    };

    let (tunnel, dialer) = Tunnel::start(settings(name, private_key, &vpn)).await?;
    if check {
        let passed = probe_all(&dialer, &urls).await;
        tunnel.stop().await;
        let code = finish(if passed { 0 } else { EXIT_ERROR }, session.disconnect(&vpn)).await;
        if passed {
            log::info!("端到端验收通过：账号密码登录、建连、隧道与公司地址访问均成功");
        }
        return Ok(code);
    }
    let tunnel = Arc::new(tunnel);
    let listener = container_listener(&socks_listen)
        .await
        .with_context(|| format!("监听 SOCKS5 地址 {socks_listen}"))?;
    let auth = if credentials.is_some() { "需要用户名密码" } else { "无认证" };
    let server = Server::new(dialer, Options { credentials, ..Options::default() });
    let failures = Arc::new(AtomicUsize::new(0));
    auth_web.set_metrics(metrics(tunnel.clone(), server.clone(), failures.clone()));
    auth_web.connecting();
    let serve = async {
        while tunnel.sample().await.since_handshake.is_none() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        auth_web.ready();
        log::info!("SOCKS5 已就绪：{socks_listen}（{auth}）");
        server.clone().serve(listener).await
    };

    let watched = tunnel.clone();
    let code = tokio::select! {
        _ = wait_for_shutdown_signal() => 0,
        _ = handshake::watch(vpn.endpoint, move || {
            let t = watched.clone();
            async move { t.sample().await }
        }) => EXIT_TIMEDOUT,
        e = serve => {
            log::error!("SOCKS5 服务停止: {e}");
            EXIT_ERROR
        }
        _ = tunnel.failed() => EXIT_ERROR,
        _ = health::watch_data(server.clone(), urls, failures) => EXIT_ERROR,
        // 运行期会话检查只用于账号密码模式：失效后可自动重登。TPS 失效后重启只会停在等待人工授权，
        // 因此保留现有隧道，直到握手或设备故障。
        _ = health::watch_session(&mut session), if password => EXIT_ERROR,
    };

    Ok(finish(code, session.disconnect(&vpn)).await)
}

async fn finish(code: i32, disconnect: impl std::future::Future<Output = Result<()>>) -> i32 {
    // 握手超时必须立即结束进程；控制面请求不能占用 R1 的 255 秒预算。
    if code == EXIT_TIMEDOUT {
        return code;
    }
    match tokio::time::timeout(DISCONNECT_TIMEOUT, disconnect).await {
        Ok(Ok(())) => log::info!("已向服务端上报断开"),
        Ok(Err(e)) => log::warn!("上报断开失败: {e:#}"),
        Err(_) => log::warn!("上报断开超过 {}s，放弃", DISCONNECT_TIMEOUT.as_secs()),
    }
    code
}

/// 依次经隧道访问 `FEILIAN_PROBE_URLS`（空格分隔）中的每个地址，全部成功才算通过。
async fn probe_all(dialer: &Dialer, urls: &[Url]) -> bool {
    if urls.is_empty() {
        log::error!("FEILIAN_PROBE_URLS 为空，没有可验收的公司地址");
        return false;
    }
    let mut passed = true;
    for url in urls {
        let site = url.origin().ascii_serialization();
        match probe(dialer, url).await {
            Ok(result) => log::info!("经隧道访问 {site}：{result}"),
            Err(e) => {
                log::error!("经隧道访问 {site} 失败：{e:#}");
                passed = false;
            }
        }
    }
    passed
}

#[derive(Debug)]
struct SiteFailure(anyhow::Error);

impl std::fmt::Display for SiteFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TCP 已连接，{:#}", self.0)
    }
}
impl std::error::Error for SiteFailure {}

async fn probe(dialer: &Dialer, url: &Url) -> Result<String> {
    let port = url.port_or_known_default().context("地址缺少端口")?;
    let target = match url.host().context("地址缺少主机名")? {
        Host::Ipv4(ip) => Target::Ip((ip, port).into()),
        Host::Ipv6(ip) => Target::Ip((ip, port).into()),
        Host::Domain(name) => Target::Domain(name.to_string(), port),
    };
    let deadline = tokio::time::Instant::now() + PROBE_TIMEOUT;
    let stream = tokio::time::timeout_at(deadline, connect_with_retry(dialer, &target, &RetryPolicy::default()))
        .await.context("隧道内 TCP 建连超时")?.context("隧道内 TCP 建连失败")?;
    check_site(stream, url, deadline).await.map_err(|e| SiteFailure(e).into())
}

async fn check_site(stream: tokio::net::TcpStream, url: &Url, deadline: tokio::time::Instant) -> Result<String> {
    use tokio::time::timeout_at;
    if url.scheme() == "https" {
        let connector = tokio_native_tls::native_tls::TlsConnector::new().context("初始化 TLS 失败")?;
        let tls = tokio_native_tls::TlsConnector::from(connector);
        let host = url.host().context("缺少 TLS 主机名")?.to_string();
        let stream = timeout_at(deadline, tls.connect(host.trim_matches(['[', ']']), stream))
            .await.context("TLS 握手超时")?.context("TLS 握手失败")?;
        let status = timeout_at(deadline, http_status(stream, url)).await.context("TLS 成功，HTTP 超时")?
            .context("TLS 成功，HTTP 探测失败")?;
        Ok(format!("TCP、TLS 成功，HTTP {status}"))
    } else {
        let status = timeout_at(deadline, http_status(stream, url)).await.context("HTTP 超时")??;
        Ok(format!("TCP 成功，HTTP {status}"))
    }
}

async fn http_status(mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin, url: &Url) -> Result<u16> {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: feilian-cli-check\r\nConnection: close\r\n\r\n",
        &url[Position::BeforePath..Position::AfterQuery],
        &url[Position::BeforeHost..Position::AfterPort],
    );
    stream.write_all(request.as_bytes()).await.context("发送 HTTP 请求")?;
    final_http_status(stream).await
}

async fn final_http_status(stream: impl tokio::io::AsyncRead + Unpin) -> Result<u16> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    // 临时响应和最终状态行共用外层截止时间与读取上限，保留同一次读取中后续响应的字节。
    let mut reader = BufReader::new(stream.take(64 * 1024));
    let mut line = Vec::new();
    let mut interim_headers = false;
    loop {
        line.clear();
        reader.read_until(b'\n', &mut line).await.context("读取 HTTP 响应")?;
        anyhow::ensure!(line.ends_with(b"\n"), "HTTP 最终响应不完整或响应头过长");
        if interim_headers {
            interim_headers = line != b"\r\n" && line != b"\n";
            continue;
        }
        let mut parts = line.split(|b| b.is_ascii_whitespace()).filter(|s| !s.is_empty());
        anyhow::ensure!(matches!(parts.next(), Some(b"HTTP/1.0" | b"HTTP/1.1")), "无效的 HTTP 响应");
        let code = parts.next().context("缺少 HTTP 状态码")?;
        anyhow::ensure!(code.len() == 3 && code.iter().all(u8::is_ascii_digit), "无效的 HTTP 状态码");
        let status: u16 = std::str::from_utf8(code)?.parse()?;
        // 101 已经切换协议，不能再按 HTTP 读取。
        if (100..200).contains(&status) && status != 101 {
            interim_headers = true;
            continue;
        }
        anyhow::ensure!((200..400).contains(&status), "HTTP {status}");
        return Ok(status);
    }
}

/// 等待 URL 的主机名可解析。成功或超过 `DNS_WAIT` 即返回，最终错误留给随后的请求报告。
async fn wait_for_dns(url: &str) {
    let Ok(url) = Url::parse(url) else { return };
    let (Some(Host::Domain(host)), Some(port)) = (url.host(), url.port_or_known_default()) else { return };
    retry_until(DNS_WAIT, DNS_RETRY, host, || tokio::net::lookup_host((host, port))).await;
}

/// 反复执行 `attempt` 直到成功或超过 `limit`，返回是否成功。只在首次失败、恢复和放弃时记录日志。
async fn retry_until<T, F, Fut>(limit: Duration, interval: Duration, what: &str, mut attempt: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = io::Result<T>>,
{
    let deadline = tokio::time::Instant::now() + limit;
    let mut failed = false;
    loop {
        match attempt().await {
            Ok(_) => {
                if failed {
                    log::info!("{what} 已可解析，继续启动");
                }
                return true;
            }
            Err(e) if tokio::time::Instant::now() >= deadline => {
                log::warn!("{} 秒内仍无法解析 {what}（{e}）", limit.as_secs());
                return false;
            }
            Err(e) if !failed => {
                log::warn!(
                    "解析 {what} 失败（{e}），网络可能尚未就绪；每 {} 秒重试，最长 {} 秒",
                    interval.as_secs(),
                    limit.as_secs()
                );
                failed = true;
            }
            Err(_) => {}
        }
        tokio::time::sleep(interval).await;
    }
}

fn settings(name: String, private_key: [u8; 32], vpn: &Vpn) -> Settings {
    Settings {
        name,
        v4: vpn.v4,
        v6: vpn.v6,
        wire_mtu: vpn.mtu,
        private_key,
        peer_key: vpn.peer_key,
        endpoint: vpn.endpoint,
        allowed_ips: vpn.allowed_ips.clone(),
        routes: vpn.routes.clone(),
        dns: vpn.dns.clone(),
        transport: match vpn.protocol {
            Protocol::Udp => Transport::Udp,
            Protocol::Tcp => Transport::Tcp,
        },
        central: vpn.central.clone(),
    }
}

fn metrics(tunnel: Arc<Tunnel>, server: Arc<Server<Dialer>>, failures: Arc<AtomicUsize>) -> Metrics {
    Arc::new(move || {
        let (tunnel, server, failures) = (tunnel.clone(), server.clone(), failures.clone());
        Box::pin(async move {
            let h = tunnel.sample().await;
            let n = tunnel.central_stats();
            let s = server.stats();
            let since = h.since_handshake.map_or(-1, |d| d.as_secs() as i64);
            format!(
                "data_probe_failures {}\nhandshake_age_seconds {since}\n\
                 rx_bytes {}\ntx_bytes {}\n\
                 central_sessions {}\ncentral_evicted {}\ncentral_refused {}\ncentral_reset_sent {}\n\
                 central_denied {}\ncentral_invalid {}\n\
                 socks_accepted {}\nsocks_active {}\nsocks_rejected {}\nsocks_accept_errors {}\n\
                 socks_dial_failed {}\nsocks_dial_cancelled {}\n",
                failures.load(Ordering::Relaxed), h.rx_bytes, h.tx_bytes, n.sessions, n.evicted, n.refused, n.reset_sent, n.denied, n.invalid,
                s.accepted, s.active, s.rejected, s.accept_errors, s.dial_failed, s.dial_cancelled,
            )
        })
    })
}

/// SIGINT 或 SIGTERM（`docker stop`）时返回，走正常的断开流程。
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => log::info!("ctrl+c received"),
        _ = term.recv() => log::info!("SIGTERM received"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn site_probe_uses_the_final_http_response() {
        let hints = "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\n";
        let ok = format!("{hints}HTTP/1.1 200 OK\r\n\r\n");
        assert_eq!(final_http_status(ok.as_bytes()).await.unwrap(), 200);
        let failed = format!("{hints}HTTP/1.1 503 Unavailable\r\n\r\n");
        assert_eq!(final_http_status(failed.as_bytes()).await.unwrap_err().to_string(), "HTTP 503");
        assert!(final_http_status(hints.as_bytes()).await.is_err());
        let switched = "HTTP/1.1 101 Switching Protocols\r\n\r\nHTTP/1.1 200 OK\r\n";
        assert!(final_http_status(switched.as_bytes()).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn handshake_timeout_skips_disconnect_and_exits_within_budget() {
        let start = tokio::time::Instant::now();
        handshake::watch("203.0.113.7:7245".parse().unwrap(), || async { handshake::Sample::default() }).await;
        let code = finish(EXIT_TIMEDOUT, async { panic!("握手超时不得发起断开上报") }).await;
        assert_eq!(code, EXIT_TIMEDOUT);
        assert!(start.elapsed() <= Duration::from_secs(255));
    }

    #[tokio::test(start_paused = true)]
    async fn dns_wait_retries_until_resolvable() {
        let start = tokio::time::Instant::now();
        let mut calls = 0;
        let resolved = retry_until(DNS_WAIT, DNS_RETRY, "test.invalid", || {
            calls += 1;
            let n = calls;
            async move { if n < 4 { Err(io::Error::other("no address")) } else { Ok(()) } }
        })
        .await;
        assert!(resolved);
        assert_eq!(calls, 4);
        assert_eq!(start.elapsed(), DNS_RETRY * 3);
    }

    #[tokio::test(start_paused = true)]
    async fn dns_wait_gives_up_after_limit() {
        let start = tokio::time::Instant::now();
        let resolved = retry_until(DNS_WAIT, DNS_RETRY, "test.invalid", || async {
            Err::<(), _>(io::Error::other("no address"))
        })
        .await;
        assert!(!resolved);
        assert!(start.elapsed() >= DNS_WAIT && start.elapsed() < DNS_WAIT + DNS_RETRY);
    }

    #[tokio::test(start_paused = true)]
    async fn normal_shutdown_bounds_disconnect_wait() {
        let start = tokio::time::Instant::now();
        assert_eq!(finish(0, std::future::pending()).await, 0);
        assert_eq!(start.elapsed(), DISCONNECT_TIMEOUT);
    }
}
