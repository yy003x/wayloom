//! 端到端集成测试：容器内 TUN + boringtun + 策略路由 + SOCKS5，对端是另一个容器里的
//! 内核 WireGuard（独立实现，验证互通）。由 `make test all` 通过 tests/recovery.sh
//! 在具备 NET_ADMIN 与 /dev/net/tun 的容器中运行；普通 `cargo test` 会跳过。

use std::env;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::process::Command;
use std::time::{Duration, Instant};

use base64::Engine as _;
use feilian_socks5::{Connect, Options, Server};
use feilian_tunnel::{CentralConfig, CentralMapping, Dialer, Settings, Transport, Tunnel};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const CLIENT: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 2);
const SERVER: Ipv4Addr = Ipv4Addr::new(10, 99, 0, 1);
const DNS_SERVER: Ipv4Addr = Ipv4Addr::new(10, 99, 0, 1);
const SERVICE_PORT: u16 = 7000;

fn pattern(offset: u64) -> u8 {
    (offset.wrapping_mul(2654435761) >> 13) as u8
}

fn key(var: &str) -> [u8; 32] {
    let raw = env::var(var).unwrap_or_else(|_| panic!("缺少 {var}"));
    base64::engine::general_purpose::STANDARD.decode(raw.trim()).unwrap().try_into().unwrap()
}

fn mbps(bytes: u64, elapsed: Duration) -> f64 {
    bytes as f64 * 8.0 / elapsed.as_secs_f64() / 1e6
}

/// 经 SOCKS5 连接测试服务（IPv4 字面量目标）。返回应答码与连接。
async fn socks_request(proxy: SocketAddr, req: Vec<u8>) -> (u8, TcpStream) {
    let mut s = TcpStream::connect(proxy).await.unwrap();
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await.unwrap();
    s.write_all(&req).await.unwrap();
    let mut reply = [0u8; 10];
    s.read_exact(&mut reply).await.unwrap();
    (reply[1], s)
}

async fn socks(proxy: SocketAddr, dst: SocketAddr) -> (u8, TcpStream) {
    let IpAddr::V4(ip) = dst.ip() else { unreachable!() };
    let mut req = vec![5, 1, 0, 1];
    req.extend_from_slice(&ip.octets());
    req.extend_from_slice(&dst.port().to_be_bytes());
    socks_request(proxy, req).await
}

/// 以域名发起 SOCKS 请求，验证客户端在隧道内解析。
async fn socks_domain(proxy: SocketAddr, name: &str, port: u16) -> (u8, TcpStream) {
    let mut req = vec![5, 1, 0, 3, name.len() as u8];
    req.extend_from_slice(name.as_bytes());
    req.extend_from_slice(&port.to_be_bytes());
    socks_request(proxy, req).await
}

async fn service(proxy: SocketAddr, mode: u8) -> TcpStream {
    let (code, mut s) = socks(proxy, SocketAddr::from((SERVER, SERVICE_PORT))).await;
    assert_eq!(code, 0, "SOCKS 建连失败");
    s.write_all(&[mode]).await.unwrap();
    s
}

async fn download(proxy: SocketAddr, size: u64) -> f64 {
    let mut s = service(proxy, b'g').await;
    s.write_all(&size.to_be_bytes()).await.unwrap();
    let start = Instant::now();
    let mut buf = vec![0u8; 256 << 10];
    let mut got = 0u64;
    loop {
        let n = s.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        for (i, b) in buf[..n].iter().enumerate() {
            assert_eq!(*b, pattern(got + i as u64), "下载内容在偏移 {} 处损坏", got + i as u64);
        }
        got += n as u64;
    }
    assert_eq!(got, size);
    mbps(size, start.elapsed())
}

async fn upload(proxy: SocketAddr, size: u64) -> f64 {
    let mut s = service(proxy, b's').await;
    let start = Instant::now();
    let mut hasher = Sha256::new();
    let chunk: Vec<u8> = (0..256u64 << 10).map(pattern).collect();
    let mut sent = 0;
    while sent < size {
        let n = (size - sent).min(chunk.len() as u64) as usize;
        s.write_all(&chunk[..n]).await.unwrap();
        hasher.update(&chunk[..n]);
        sent += n as u64;
    }
    s.shutdown().await.unwrap();
    let mut reply = [0u8; 40];
    s.read_exact(&mut reply).await.unwrap();
    let elapsed = start.elapsed();
    assert_eq!(u64::from_be_bytes(reply[..8].try_into().unwrap()), size);
    assert_eq!(&reply[8..], hasher.finalize().as_slice(), "上传内容损坏");
    mbps(size, elapsed)
}

async fn echo_rtt(proxy: SocketAddr) -> Duration {
    let mut s = service(proxy, b'e').await;
    let start = Instant::now();
    s.write_all(b"ping").await.unwrap();
    let mut b = [0u8; 4];
    s.read_exact(&mut b).await.unwrap();
    assert_eq!(&b, b"ping");
    start.elapsed()
}

fn congestion_control(s: &TcpStream) -> String {
    let mut name = [0u8; 16];
    let mut len = name.len() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(s.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_CONGESTION, name.as_mut_ptr().cast(), &mut len)
    };
    assert_eq!(rc, 0);
    String::from_utf8_lossy(&name[..len as usize]).trim_end_matches('\0').to_string()
}

fn tc_run(args: &[&str]) {
    let status = Command::new("tc").args(args).status().expect("执行 tc");
    assert!(status.success(), "tc {args:?}");
}

/// 同时丢弃本端 egress 和 ingress。root netem 只影响 egress，单向丢包时网关的握手
/// 响应仍能到达；ingress qdisc + matchall drop 补齐另一个方向。
fn outage(enable: bool) {
    if enable {
        netem(Some("loss 100%"));
        tc_run(&["qdisc", "add", "dev", "eth0", "handle", "ffff:", "ingress"]);
        tc_run(&[
            "filter", "add", "dev", "eth0", "parent", "ffff:", "protocol", "all", "matchall",
            "action", "drop",
        ]);
    } else {
        tc_run(&["qdisc", "del", "dev", "eth0", "ingress"]);
        netem(None);
    }
}

/// 在本容器 eth0 上设置（`Some`）或清除（`None`）netem。
fn netem(args: Option<&str>) {
    let mut tc = Command::new("tc");
    match args {
        Some(a) => tc.args(["qdisc", "replace", "dev", "eth0", "root", "netem"]).args(a.split(' ')),
        None => tc.args(["qdisc", "del", "dev", "eth0", "root"]),
    };
    assert!(tc.status().unwrap().success(), "tc {args:?}");
}

fn gateway_port(transport: Transport) -> u16 {
    if transport == Transport::Tcp { 7245 } else { 51820 }
}

fn settings(transport: Transport, gateway: IpAddr) -> Settings {
    let routes = vec!["10.99.0.0/24".parse().unwrap()];
    Settings {
        name: "corplink".into(),
        v4: CLIENT,
        v6: None,
        wire_mtu: 1420,
        private_key: key("FEILIAN_IT_CLIENT_KEY"),
        peer_key: key("FEILIAN_IT_GATEWAY_PUB"),
        endpoint: SocketAddr::new(gateway, gateway_port(transport)),
        allowed_ips: routes.clone(),
        routes,
        dns: vec![IpAddr::V4(DNS_SERVER)],
        transport,
        central: CentralConfig::default(),
    }
}

fn central_settings(transport: Transport, gateway: IpAddr) -> Settings {
    let mut settings = settings(transport, gateway);
    settings.central = CentralConfig {
        mappings: vec![CentralMapping {
            ips: vec!["10.99.0.0/24".into()],
            nat_ip: "169.254.42.1".into(),
        }],
        allowed_ips: vec!["10.99.0.0/24".into()],
    };
    settings.allowed_ips.push("169.254.42.1/32".parse().unwrap());
    settings
}

fn print_nonzero_netstat(prefix: &str, path: &str) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let mut lines = text.lines();
    while let (Some(names), Some(values)) = (lines.next(), lines.next()) {
        if !names.starts_with(prefix) {
            continue;
        }
        let names: Vec<_> = names.split_whitespace().collect();
        let values: Vec<_> = values.split_whitespace().collect();
        for (name, value) in names.iter().zip(values.iter()).skip(1) {
            if *value != "0" {
                println!("{prefix} {name}={value}");
            }
        }
    }
}

fn status_field(name: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(name)?.split_whitespace().next()?.parse().ok())
        .unwrap_or_else(|| panic!("/proc/self/status 缺少 {name}"))
}

fn fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

fn alive_tasks() -> usize {
    tokio::runtime::Handle::current().metrics().num_alive_tasks()
}

/// 缩短半关闭等待，使“客户端退出、上游静默”的资源释放能在测试时限内验证。
fn server_options() -> Options {
    Options {
        half_close_timeout: Duration::from_secs(2),
        stall_timeout: Duration::from_secs(2),
        ..Options::default()
    }
}

async fn active_after(server: &feilian_socks5::Server<Dialer>, phase: &str) -> usize {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let active = server.stats().active;
    println!("active after {phase}: {active}");
    active
}

async fn wait_for_handshake(tunnel: &Tunnel, deadline: Duration, what: &str) -> Duration {
    let until = Instant::now() + deadline;
    loop {
        let sample = tunnel.sample().await;
        if let Some(gap) = sample.since_handshake {
            if gap < Duration::from_secs(20) {
                return gap;
            }
        }
        assert!(Instant::now() < until, "{what}：{sample:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要 NET_ADMIN、/dev/net/tun 与网关容器，由 make test all 运行"]
async fn tunnel_through_kernel_wireguard_gateway() {
    let _ = env_logger::builder().is_test(true).filter_level(log::LevelFilter::Info).try_init();
    let gateway: IpAddr = env::var("FEILIAN_IT_GATEWAY").expect("FEILIAN_IT_GATEWAY").parse().unwrap();
    let transport = match env::var("FEILIAN_IT_TRANSPORT").as_deref() {
        Ok("tcp") => Transport::Tcp,
        _ => Transport::Udp,
    };
    let port = gateway_port(transport);
    let (tunnel, dialer) = Tunnel::start(settings(transport, gateway)).await.expect("启动隧道");

    // 1. 握手完成，并能读到网关地址。
    let deadline = Instant::now() + Duration::from_secs(15);
    let sample = loop {
        let s = tunnel.sample().await;
        if s.since_handshake.is_some() {
            break s;
        }
        assert!(Instant::now() < deadline, "15 秒内没有完成握手");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(sample.endpoint.map(|e| e.port()), Some(port));

    // 2. 出站连接使用 BBR。
    let direct = dialer.connect(SocketAddr::from((SERVER, SERVICE_PORT))).await.expect("隧道内直连");
    assert_eq!(congestion_control(&direct), "bbr");
    drop(direct);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let server = Server::new(dialer, server_options());
    tokio::spawn(server.clone().serve(listener));

    // 2b. 域名在隧道内解析：DNS 查询从隧道地址发出，响应经网关返回。
    let (code, mut echo) = socks_domain(proxy, "svc.test", SERVICE_PORT).await;
    assert_eq!(code, 0, "域名解析或建连失败");
    echo.write_all(b"e").await.unwrap();
    echo.write_all(b"dns").await.unwrap();
    let mut echoed = [0u8; 3];
    echo.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"dns");
    drop(echo);
    // 不存在的域名映射为 host unreachable，且不重试到超时。
    let started = Instant::now();
    let (code, _) = socks_domain(proxy, "missing.test", 80).await;
    assert_eq!(code, 4, "NXDOMAIN 应答应为 host unreachable");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    active_after(&server, "dns").await;

    // 3. 往返与大 body（双向 64 MiB，逐字节校验）。
    println!("echo RTT {:?}", echo_rtt(proxy).await);
    println!("download 64 MiB: {:.0} Mbit/s", download(proxy, 64 << 20).await);
    println!("upload 64 MiB: {:.0} Mbit/s", upload(proxy, 64 << 20).await);

    // 4. 并发大 body。
    let parallel: Vec<_> = (0..4).map(|_| tokio::spawn(download(proxy, 16 << 20))).collect();
    for t in parallel {
        t.await.unwrap();
    }
    active_after(&server, "transfer").await;

    // 5. 不在 VPN 路由内的目标立即失败（unreachable 默认路由），不等待超时。
    let start = Instant::now();
    let (code, _) = socks(proxy, "192.0.2.1:80".parse().unwrap()).await;
    // unreachable 路由使 connect 立即以 EHOSTUNREACH 失败，对应 host unreachable。
    assert_eq!(code, 4, "应答应为 host unreachable");
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());

    // 6. 对端拒绝（RST 经隧道返回）：不重试，立即回报。
    let start = Instant::now();
    let (code, _) = socks(proxy, SocketAddr::from((SERVER, 1))).await;
    assert_eq!(code, 5, "应答应为 connection refused");
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    active_after(&server, "routing").await;

    // 7. 32 条被慢接收端阻塞的上传不影响其他连接，且内存有界（容器上限 256 MiB）。
    let mut stalled = Vec::new();
    for _ in 0..32 {
        let mut s = service(proxy, b'h').await;
        stalled.push(tokio::spawn(async move {
            let chunk = vec![0x5au8; 1 << 20];
            loop {
                if s.write_all(&chunk).await.is_err() {
                    return;
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let rtt = echo_rtt(proxy).await;
    assert!(rtt < Duration::from_secs(2), "阻塞连接拖慢了其他连接: {rtt:?}");
    println!("download with 32 stalled uploads: {:.0} Mbit/s", download(proxy, 16 << 20).await);
    active_after(&server, "stalled uploads before abort").await;
    for t in &stalled {
        t.abort();
    }
    // 取消后会话必须全部释放，不能留下半关闭连接占住配额或文件描述符。
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last = usize::MAX;
    while server.stats().active != 0 {
        let stats = server.stats();
        if stats.active != last {
            println!("等待阻塞会话释放：active={}", stats.active);
            last = stats.active;
        }
        if Instant::now() >= deadline {
            for args in [["-tanp"], ["-uanp"]] {
                if let Ok(out) = Command::new("ss").args(args).output() {
                    println!("{}", String::from_utf8_lossy(&out.stdout));
                }
            }
            panic!("阻塞连接未释放：{stats:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 8. 有损链路上的上传（BBR）：外层 10 ms 延迟、0.1% 丢包。
    if transport == Transport::Udp {
        netem(Some("delay 10ms loss 0.1%"));
        let rate = upload(proxy, 32 << 20).await;
        println!("upload 32 MiB with 0.1% loss: {rate:.0} Mbit/s");
        netem(None);
        assert!(rate > 40.0, "有损链路上传过慢: {rate:.0} Mbit/s");
    }

    // 9. 统计。
    let sample = tunnel.sample().await;
    assert!(sample.rx_bytes > 64 << 20 && sample.tx_bytes > 64 << 20, "{sample:?}");
    let stats = server.stats();
    assert_eq!(stats.accept_errors, 0);
    println!("{stats:?}");

    // 10. 外层完全中断 60 秒（未超过 WireGuard 会话有效期）后恢复：旧会话仍可承载数据，
    // 数据面应在恢复后立即可用。更长的 135 秒中断实测不会在恢复后 60 秒内重新握手，
    // 由 240 秒监控退出、Docker 重启恢复，见进程级恢复测试。
    if transport == Transport::Udp {
        outage(true);
        tokio::time::sleep(Duration::from_secs(60)).await;
        let during = tunnel.sample().await;
        assert!(
            during.since_handshake.is_some_and(|gap| gap >= Duration::from_secs(50)),
            "中断期间握手间隔没有增长：{during:?}"
        );
        outage(false);
        let rate = tokio::time::timeout(Duration::from_secs(60), download(proxy, 8 << 20))
            .await
            .expect("外层恢复后 60 秒内数据面没有恢复");
        println!("download after 60s outage: {rate:.0} Mbit/s");
    }

    // 11. 同名 TUN 重建：停止旧隧道后在同一容器网络命名空间重新建立 TUN、策略路由与
    // WireGuard，验证旧规则不会残留、数据面恢复。设备致命错误（TUN/队列故障）保留为
    // 代码分支；外层路由不可达不会触发它，最终由 240 秒握手监控处理（进程级测试）。
    tokio::time::timeout(Duration::from_secs(10), tunnel.stop())
        .await
        .expect("旧隧道无法停止");
    // 设备停止后旧 TUN 可能仍短暂占用名字；显式删除后再重建，模拟容器内重启。
    let _ = Command::new("ip").args(["link", "del", "corplink"]).status();

    // 重新建立同名 TUN、策略路由与 WireGuard，并验证数据面恢复。
    let (tunnel, dialer) = Tunnel::start(settings(transport, gateway)).await.expect("重建隧道");
    wait_for_handshake(&tunnel, Duration::from_secs(20), "重建后没有握手").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let server = Server::new(dialer, server_options());
    tokio::spawn(server.clone().serve(listener));
    download(proxy, 8 << 20).await;

    // 12. 连接抖动与资源边界：大量短连接与建连失败后，FD、任务数与 RSS 不应持续增长。
    for _ in 0..16 {
        download(proxy, 64 << 10).await;
    }
    let (fd0, rss0, tasks0) = (fd_count(), status_field("VmRSS:"), alive_tasks());
    let mut workers = Vec::new();
    for _ in 0..16 {
        workers.push(tokio::spawn(async move {
            for _ in 0..16 {
                download(proxy, 64 << 10).await;
            }
        }));
    }
    for worker in workers {
        worker.await.unwrap();
    }
    let mut failures = Vec::new();
    for _ in 0..8 {
        failures.push(tokio::spawn(async move {
            for _ in 0..16 {
                let (code, _) = socks(proxy, SocketAddr::from((SERVER, 1))).await;
                assert_eq!(code, 5, "被拒绝的建连应答应为 connection refused");
            }
        }));
    }
    for failure in failures {
        failure.await.unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.stats().active != 0 {
        assert!(Instant::now() < deadline, "连接未释放：{:?}", server.stats());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (fd1, rss1, tasks1) = (fd_count(), status_field("VmRSS:"), alive_tasks());
    println!("soak: fd {fd0}->{fd1}, rss {rss0}->{rss1} KiB, tasks {tasks0}->{tasks1}");
    assert!(fd1 <= fd0 + 16, "文件描述符增长：{fd0} -> {fd1}");
    assert!(tasks1 <= tasks0 + 16, "任务数增长：{tasks0} -> {tasks1}");
    assert!(rss1 <= rss0 + 32 * 1024, "RSS 增长：{rss0} -> {rss1} KiB");
    tunnel.stop().await;
}

/// Central IPNats 端到端：客户端 Engine 改写 → boringtun → 内核 WireGuard → 网关侧
/// testkit 的 TUN 转发与反向改写（回包携带真实网关的 `0x7e` 选项），覆盖 TCP、UDP DNS 与双向数据。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要 NET_ADMIN、/dev/net/tun、Central 网关与内核 WireGuard，由 make test all 运行"]
async fn central_nat_through_kernel_wireguard_gateway() {
    let _ = env_logger::builder().is_test(true).filter_level(log::LevelFilter::Debug).try_init();
    let gateway: IpAddr = env::var("FEILIAN_IT_GATEWAY").expect("FEILIAN_IT_GATEWAY").parse().unwrap();
    let transport = match env::var("FEILIAN_IT_TRANSPORT").as_deref() {
        Ok("tcp") => Transport::Tcp,
        _ => Transport::Udp,
    };
    let (tunnel, dialer) = Tunnel::start(central_settings(transport, gateway))
        .await
        .expect("启动 Central 隧道");
    wait_for_handshake(&tunnel, Duration::from_secs(20), "Central 隧道没有握手").await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    let server = Server::new(dialer, server_options());
    tokio::spawn(server.clone().serve(listener));

    let (code, probe) = socks(proxy, SocketAddr::from((SERVER, SERVICE_PORT))).await;
    println!(
        "central first connect code={code}, central={:?}, server={:?}",
        tunnel.central_stats(),
        server.stats()
    );
    if code != 0 {
        println!("sample={:?}", tunnel.sample().await);
        for (label, path) in [
            ("Tcp:", "/proc/net/snmp"),
            ("Ip:", "/proc/net/snmp"),
            ("TcpExt:", "/proc/net/netstat"),
            ("IpExt:", "/proc/net/netstat"),
        ] {
            print_nonzero_netstat(label, path);
        }
        if let Ok(out) = Command::new("ss").args(["-tanp"]).output() {
            println!("{}", String::from_utf8_lossy(&out.stdout));
        }
    }
    assert_eq!(code, 0, "Central TCP 建连失败");
    drop(probe);
    echo_rtt(proxy).await;
    println!("central download: {:.0} Mbit/s", download(proxy, 8 << 20).await);
    println!("central upload: {:.0} Mbit/s", upload(proxy, 1 << 20).await);

    // DNS 查询（UDP）与随后的 TCP 建连都经过同一 Central 映射。
    let (code, mut echo) = socks_domain(proxy, "svc.test", SERVICE_PORT).await;
    assert_eq!(code, 0, "Central 域名解析或建连失败");
    echo.write_all(b"e").await.unwrap();
    echo.write_all(b"central").await.unwrap();
    let mut got = [0u8; 7];
    echo.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"central");

    let stats = tunnel.central_stats();
    println!("central stats: {stats:?}");
    assert!(stats.sessions > 0, "Central 会话没有建立：{stats:?}");
    assert_eq!((stats.denied, stats.invalid), (0, 0), "{stats:?}");
    assert_eq!(server.stats().dial_failed, 0);
    tunnel.stop().await;
}
