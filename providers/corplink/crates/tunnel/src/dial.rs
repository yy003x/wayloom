//! SOCKS 出站：在隧道内解析域名，并从隧道地址发起内核 TCP 连接。
//!
//! 绑定隧道源地址后，策略路由把连接送入 TUN；连接使用 BBR（对丢包不敏感，
//! 上传在有损链路上远比 cubic 稳定）和 TCP keepalive。

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use feilian_socks5::{Connect, Target};
use hickory_resolver::config::{
    LookupIpStrategy, NameServerConfig, ResolveHosts, ResolverConfig, ResolverOpts,
};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::Resolver;
use ipnetwork::IpNetwork;
use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpSocket, TcpStream};

/// 拥塞控制算法。内核在首次使用时自动加载 tcp_bbr 模块（容器具备 NET_ADMIN）。
pub const CONGESTION_CONTROL: &str = "bbr";

/// keepalive 只限制无应答的空闲时间，不限制连接寿命：空闲 30 秒后开始探测，
/// 每 30 秒一次，连续 9 次无应答（约 5 分钟）才断开。
const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const KEEPALIVE_RETRIES: u32 = 9;

const DNS_TIMEOUT: Duration = Duration::from_secs(2);
const DNS_ATTEMPTS: usize = 2;
const DNS_CACHE_SIZE: u64 = 1024;

pub struct Dialer {
    v4: Ipv4Addr,
    v6: Option<Ipv6Addr>,
    resolver: Option<Resolver<TokioRuntimeProvider>>,
    bbr_warned: AtomicBool,
    routes: Vec<IpNetwork>,
}

impl Dialer {
    /// `dns` 为隧道内的 DNS 服务器；查询从隧道地址发出，因此同样经过隧道。
    pub fn new(v4: Ipv4Addr, v6: Option<Ipv6Addr>, dns: &[IpAddr], routes: Vec<IpNetwork>) -> io::Result<Self> {
        let mut config = ResolverConfig::default();
        for &ip in dns {
            let bind = match ip {
                IpAddr::V4(_) => IpAddr::V4(v4),
                IpAddr::V6(_) => match v6 {
                    Some(v6) => IpAddr::V6(v6),
                    None => continue,
                },
            };
            let mut server = NameServerConfig::udp_and_tcp(ip);
            for c in &mut server.connections {
                c.bind_addr = Some(SocketAddr::new(bind, 0));
            }
            config.add_name_server(server);
        }
        let resolver = if config.name_servers.is_empty() {
            log::warn!("VPN 未下发可用的 DNS 服务器，SOCKS 只能连接 IP 地址");
            None
        } else {
            Some(build_resolver(config, v6.is_some())?)
        };
        Ok(Dialer { v4, v6, resolver, routes, bbr_warned: AtomicBool::new(false) })
    }

    fn source(&self, dst: IpAddr) -> io::Result<IpAddr> {
        match dst {
            IpAddr::V4(_) => Ok(IpAddr::V4(self.v4)),
            IpAddr::V6(_) => self
                .v6
                .map(IpAddr::V6)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NetworkUnreachable, "隧道没有 IPv6 地址")),
        }
    }

    fn socket(&self, dst: SocketAddr) -> io::Result<TcpSocket> {
        // Linux 的 local 表先于策略路由查询；本地地址也必须受目标策略约束。
        if !self.routes.iter().any(|route| route.contains(dst.ip())) {
            return Err(io::Error::new(io::ErrorKind::HostUnreachable, "目标不在 VPN 路由范围内"));
        }
        let socket = if dst.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
        let sock = SockRef::from(&socket);
        // 限制内核自动扩窗。Linux 按请求值的两倍记账，上游每条连接收发合计最多 1 MiB。
        sock.set_recv_buffer_size(256 << 10)?;
        sock.set_send_buffer_size(256 << 10)?;
        // 绑定源地址但推迟到 connect 才分配端口（端口按四元组复用，不会因先 bind 而提前耗尽）。
        // 该选项位于 SOL_IP，对 IPv6 套接字同样有效。
        crate::set_int_option(&socket, libc::IPPROTO_IP, libc::IP_BIND_ADDRESS_NO_PORT, 1)?;
        socket.bind(SocketAddr::new(self.source(dst.ip())?, 0))?;
        sock.set_tcp_keepalive(
            &TcpKeepalive::new()
                .with_time(KEEPALIVE_IDLE)
                .with_interval(KEEPALIVE_INTERVAL)
                .with_retries(KEEPALIVE_RETRIES),
        )?;
        sock.set_tcp_nodelay(true)?;
        if let Err(e) = sock.set_tcp_congestion(CONGESTION_CONTROL.as_bytes()) {
            if !self.bbr_warned.swap(true, Ordering::Relaxed) {
                log::warn!("无法启用 {CONGESTION_CONTROL} 拥塞控制，使用系统默认算法: {e}");
            }
        }
        Ok(socket)
    }
}

fn build_resolver(config: ResolverConfig, v6: bool) -> io::Result<Resolver<TokioRuntimeProvider>> {
    let mut opts = ResolverOpts::default();
    opts.timeout = DNS_TIMEOUT;
    opts.attempts = DNS_ATTEMPTS;
    opts.cache_size = DNS_CACHE_SIZE;
    opts.use_hosts_file = ResolveHosts::Never;
    // 双栈必须保留 AAAA 候选；仅在 A 查询失败时查询 AAAA 会丢掉 TCP 的 IPv6 回退。
    opts.ip_strategy = if v6 { LookupIpStrategy::Ipv4AndIpv6 } else { LookupIpStrategy::Ipv4Only };
    Resolver::builder_with_config(config, TokioRuntimeProvider::default())
        .with_options(opts)
        .build()
        .map_err(io::Error::other)
}

/// 候选地址排序：IPv4 优先，去掉隧道无法到达的地址族。
pub fn order_addresses(ips: impl IntoIterator<Item = IpAddr>, port: u16, v6: bool) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    for ip in ips {
        let a = SocketAddr::new(ip, port);
        if (ip.is_ipv4() || v6) && !out.contains(&a) {
            out.push(a);
        }
    }
    out.sort_by_key(|a| a.is_ipv6());
    out
}

fn dns_error(e: hickory_resolver::net::NetError) -> io::Error {
    let text = e.to_string();
    let kind = if e.is_no_records_found() || e.is_nx_domain() {
        io::ErrorKind::NotFound
    } else if text.contains("timed out") || text.contains("timeout") {
        io::ErrorKind::TimedOut
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(kind, format!("域名解析失败: {text}"))
}

impl Connect for Dialer {
    async fn resolve(&self, target: &Target) -> io::Result<Vec<SocketAddr>> {
        match target {
            Target::Ip(a) => Ok(vec![*a]),
            Target::Domain(name, port) => {
                let resolver = self
                    .resolver
                    .as_ref()
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "没有可用的 VPN DNS"))?;
                let lookup = resolver.lookup_ip(name.as_str()).await.map_err(dns_error)?;
                let addrs = order_addresses(lookup.iter(), *port, self.v6.is_some());
                if addrs.is_empty() {
                    return Err(io::Error::new(io::ErrorKind::NotFound, format!("{name} 没有可用地址")));
                }
                Ok(addrs)
            }
        }
    }

    async fn connect(&self, addr: SocketAddr) -> io::Result<TcpStream> {
        self.socket(addr)?.connect(addr).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_first_and_unreachable_families_dropped() {
        let ips: Vec<IpAddr> = ["fd00::1", "198.18.0.1", "198.18.0.2", "198.18.0.1"].iter().map(|s| s.parse().unwrap()).collect();
        let v4_only = order_addresses(ips.clone(), 443, false);
        assert_eq!(v4_only, vec!["198.18.0.1:443".parse().unwrap(), "198.18.0.2:443".parse().unwrap()]);
        let dual = order_addresses(ips, 443, true);
        assert_eq!(dual.last().unwrap(), &"[fd00::1]:443".parse::<SocketAddr>().unwrap());
        assert_eq!(dual.len(), 3);
    }

    #[test]
    fn local_table_cannot_bypass_destination_policy() {
        let dialer = Dialer::new(Ipv4Addr::LOCALHOST, None, &[], vec!["198.18.0.0/15".parse().unwrap()]).unwrap();
        let error = dialer.socket("127.0.0.1:18080".parse().unwrap()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::HostUnreachable);
    }

    #[tokio::test]
    async fn dual_stack_dns_keeps_ipv6_when_a_record_exists() {
        use hickory_resolver::proto::op::Message;
        use hickory_resolver::proto::rr::{RData, Record, RecordType, rdata::{A, AAAA}};
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut buf = [0; 4096];
            loop {
                let (n, from) = socket.recv_from(&mut buf).await.unwrap();
                let request = Message::from_vec(&buf[..n]).unwrap();
                let query = request.queries[0].clone();
                let data = match query.query_type() {
                    RecordType::A => RData::A(A::new(192, 0, 2, 1)),
                    RecordType::AAAA => RData::AAAA(AAAA("2001:db8::1".parse().unwrap())),
                    _ => continue,
                };
                let mut response = Message::response(request.id, request.op_code);
                response.metadata.recursion_available = true;
                response.add_query(query.clone()).add_answer(Record::from_rdata(query.name().clone(), 60, data));
                socket.send_to(&response.to_vec().unwrap(), from).await.unwrap();
            }
        });
        let mut config = ResolverConfig::default();
        let mut ns = NameServerConfig::udp_and_tcp(addr.ip());
        for connection in &mut ns.connections {
            connection.port = addr.port();
        }
        config.add_name_server(ns);
        for dual in [true, false] {
            let resolver = build_resolver(config.clone(), dual).unwrap();
            let result = resolver.lookup_ip("dual.example.").await.unwrap();
            let addresses: Vec<_> = result.iter().collect();
            assert!(addresses.contains(&"192.0.2.1".parse().unwrap()));
            assert_eq!(addresses.contains(&"2001:db8::1".parse().unwrap()), dual);
        }
        task.abort();
    }
}
