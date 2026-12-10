//! WireGuard 数据循环：boringtun 的 `Tunn` 负责握手、加解密与计时器，本模块负责搬运报文。
//!
//! - TUN → Central 出站改写 → 加密 → 外层（UDP 或 TCP）
//! - 外层 → 解密 → AllowedIPs 校验 → Central 入站还原 → TUN
//! - 每 250 ms 驱动一次 WireGuard 计时器（换密钥、重传握手、持续保活）
//!
//! 解密后的 IPv4 报文按 RFC 791 处理：IHL 为 5–15 都合法。Central 网关的回包携带
//! 8 字节 `0x7e` 选项（IHL=7），由 Central 引擎去除。

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use boringtun::noise::errors::WireGuardError;
use boringtun::noise::{Tunn, TunnResult};
use bytes::BytesMut;
use feilian_centralnat::{Adapter, Egress};
use ipnetwork::IpNetwork;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::tcp_transport::{self, TcpRecv, TcpSend, MAX_SEGMENT_SIZE};
use crate::tun::Tun;

/// boringtun 要求的计时器驱动周期。
const TIMER_TICK: Duration = Duration::from_millis(250);
/// 加解密输出缓冲：最大外层报文加上 WireGuard 头与认证标签。
const WIRE_BUF: usize = MAX_SEGMENT_SIZE + 64;

pub enum Outer {
    Udp(Arc<UdpSocket>),
    Tcp(TcpSend, TcpRecv),
}

enum OuterSend {
    Udp(Arc<UdpSocket>),
    Tcp(TcpSend),
}

enum OuterRecv {
    Udp(Arc<UdpSocket>),
    Tcp(TcpRecv),
}

impl Outer {
    pub fn tcp(endpoint: SocketAddr) -> Outer {
        let (send, recv) = tcp_transport::pair(endpoint);
        Outer::Tcp(send, recv)
    }

    fn split(self) -> (OuterSend, OuterRecv) {
        match self {
            Outer::Udp(s) => (OuterSend::Udp(s.clone()), OuterRecv::Udp(s)),
            Outer::Tcp(send, recv) => (OuterSend::Tcp(send), OuterRecv::Tcp(recv)),
        }
    }
}

/// 唯一的 peer：网关的外层地址与 AllowedIPs。
pub struct Peer {
    pub endpoint: SocketAddr,
    pub allowed_ips: Vec<IpNetwork>,
}

struct Shared {
    tunn: Mutex<Tunn>,
    tun: Tun,
    adapter: Arc<Adapter>,
    outer: OuterSend,
    peer: Peer,
}

impl Shared {
    /// 外层发送失败（例如路由暂时不可达）不是致命错误：报文丢弃，由 WireGuard
    /// 重传与握手监控处理。
    async fn send(&self, packet: &[u8]) {
        let result = match &self.outer {
            OuterSend::Udp(s) => s.send_to(packet, self.peer.endpoint).await.map(drop),
            OuterSend::Tcp(s) => s.send(packet).await,
        };
        if let Err(e) = result {
            log::debug!("外层发送到 {} 失败: {e}", self.peer.endpoint);
        }
    }

    /// WireGuard 的密钥路由：只接受源地址落在该 peer AllowedIPs 内的报文。
    fn allowed(&self, src: IpAddr) -> bool {
        self.peer.allowed_ips.iter().any(|n| n.contains(src))
    }
}

/// `Tunn` 的结果引用的是传入缓冲区的一段；记录位置后释放锁，再做异步收发。
enum Step {
    Network(Range<usize>),
    Tunnel(Range<usize>, IpAddr),
    Done,
}

/// `part` 在起始地址为 `base` 的缓冲区中的位置。
fn span(base: *const u8, part: &[u8]) -> Range<usize> {
    let start = part.as_ptr() as usize - base as usize;
    start..start + part.len()
}

fn step(base: *const u8, result: TunnResult<'_>) -> Step {
    match result {
        TunnResult::WriteToNetwork(p) => Step::Network(span(base, p)),
        TunnResult::WriteToTunnelV4(p, src) => Step::Tunnel(span(base, p), src.into()),
        TunnResult::WriteToTunnelV6(p, src) => Step::Tunnel(span(base, p), src.into()),
        TunnResult::Done => Step::Done,
        // 会话过期由计时器重新握手；其余是无法认证或格式错误的外层报文，丢弃。
        TunnResult::Err(WireGuardError::ConnectionExpired) => Step::Done,
        TunnResult::Err(e) => {
            log::debug!("WireGuard 丢弃报文: {e:?}");
            Step::Done
        }
    }
}

/// 运行中的数据循环。丢弃或 `stop` 时结束全部任务并关闭 TUN 与外层。
pub struct Device {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl Device {
    pub fn start(
        tunn: Tunn,
        tun: Tun,
        adapter: Arc<Adapter>,
        outer: Outer,
        peer: Peer,
        tun_mtu: usize,
        failed: watch::Sender<bool>,
    ) -> Device {
        let (send, recv) = outer.split();
        let shared = Arc::new(Shared { tunn: Mutex::new(tunn), tun, adapter, outer: send, peer });
        let failed = Arc::new(failed);
        let fatal = |name: &'static str, failed: Arc<watch::Sender<bool>>| {
            move |result: io::Result<()>| {
                if let Err(e) = result {
                    log::error!("WireGuard {name}发生不可恢复的错误: {e}");
                    let _ = failed.send(true);
                }
            }
        };
        let s = shared.clone();
        let on_exit = fatal("TUN 读取", failed.clone());
        let outbound = tokio::spawn(async move { on_exit(outbound(&s, tun_mtu).await) });
        let s = shared.clone();
        let on_exit = fatal("外层接收", failed);
        let inbound = tokio::spawn(async move { on_exit(inbound(&s, recv).await) });
        let s = shared.clone();
        let timers = tokio::spawn(async move { timers(&s).await });
        Device { shared, tasks: vec![outbound, inbound, timers] }
    }

    /// 距最后一次握手的时长、发送字节、接收字节。
    pub fn stats(&self) -> (Option<Duration>, u64, u64) {
        let (since, tx, rx, _, _) = self.shared.tunn.lock().unwrap().stats();
        (since, tx as u64, rx as u64)
    }

    pub async fn stop(mut self) {
        for t in &self.tasks {
            t.abort();
        }
        for t in self.tasks.drain(..) {
            let _ = t.await;
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// 本地协议栈 → 隧道。
async fn outbound(s: &Shared, tun_mtu: usize) -> io::Result<()> {
    let mut wire = vec![0u8; WIRE_BUF];
    let mut egress = Vec::new();
    loop {
        // 没有 GSO 时，TUN 读出的报文不超过接口 MTU。
        let mut packet = BytesMut::zeroed(tun_mtu);
        let n = s.tun.recv(&mut packet).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "TUN 设备已关闭"));
        }
        packet.truncate(n);
        s.adapter.egress(packet, &mut egress);
        for e in egress.drain(..) {
            match e {
                Egress::Wire(b) => {
                    let next = step(wire.as_ptr(), s.tunn.lock().unwrap().encapsulate(&b, &mut wire));
                    if let Step::Network(r) = next {
                        s.send(&wire[r]).await;
                    }
                }
                // Central 适配层生成的 ICMP（PMTU）或 RST，直接交回本地协议栈。
                Egress::Local(b) => s.tun.send(&b).await?,
            }
        }
    }
}

/// 隧道 → 本地协议栈。
async fn inbound(s: &Shared, mut recv: OuterRecv) -> io::Result<()> {
    let mut datagram = vec![0u8; WIRE_BUF];
    let mut wire = vec![0u8; WIRE_BUF];
    loop {
        let (frame, from) = match &mut recv {
            OuterRecv::Udp(sock) => {
                let (n, from) = sock.recv_from(&mut datagram).await?;
                (&datagram[..n], from)
            }
            OuterRecv::Tcp(r) => {
                let frame = r.recv().await?;
                datagram[..frame.len()].copy_from_slice(&frame);
                (&datagram[..frame.len()], s.peer.endpoint)
            }
        };
        let mut input = frame;
        loop {
            let next = step(wire.as_ptr(), s.tunn.lock().unwrap().decapsulate(Some(from.ip()), input, &mut wire));
            // 返回握手响应或 cookie 后，用空输入继续调用，发出排队等待握手的报文。
            input = &[];
            match next {
                Step::Network(r) => s.send(&wire[r]).await,
                Step::Tunnel(r, src) => {
                    if !s.allowed(src) {
                        log::debug!("丢弃来自 {src} 的报文：不在 AllowedIPs 内");
                    } else if let Some(b) = s.adapter.ingress(BytesMut::from(&wire[r])) {
                        write_tun(s, &b).await?;
                    }
                    break;
                }
                Step::Done => break,
            }
        }
    }
}

/// 本地协议栈拒绝的单个报文（如格式错误）不影响后续报文；其余写入错误视为设备故障。
async fn write_tun(s: &Shared, packet: &[u8]) -> io::Result<()> {
    match s.tun.send(packet).await {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
            log::debug!("TUN 拒绝报文: {e}");
            Ok(())
        }
        r => r,
    }
}

async fn timers(s: &Shared) {
    let mut wire = vec![0u8; WIRE_BUF];
    let mut tick = tokio::time::interval(TIMER_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let next = step(wire.as_ptr(), s.tunn.lock().unwrap().update_timers(&mut wire));
        if let Step::Network(r) = next {
            s.send(&wire[r]).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use boringtun::x25519::{PublicKey, StaticSecret};

    use super::*;

    fn pair() -> (Tunn, Tunn) {
        let a = StaticSecret::from([1u8; 32]);
        let b = StaticSecret::from([2u8; 32]);
        let (pa, pb) = (PublicKey::from(&a), PublicKey::from(&b));
        (Tunn::new(a, pb, None, None, 1, None), Tunn::new(b, pa, None, None, 2, None))
    }

    /// 完成一次握手：发起方首个报文触发握手，响应后排队的报文随之发出。
    fn handshake(client: &mut Tunn, server: &mut Tunn) {
        let mut buf = vec![0u8; WIRE_BUF];
        let mut out = vec![0u8; WIRE_BUF];
        let init = match client.format_handshake_initiation(&mut buf, false) {
            TunnResult::WriteToNetwork(p) => p.to_vec(),
            r => panic!("握手发起失败: {r:?}"),
        };
        let resp = match server.decapsulate(None, &init, &mut out) {
            TunnResult::WriteToNetwork(p) => p.to_vec(),
            r => panic!("握手响应失败: {r:?}"),
        };
        match client.decapsulate(None, &resp, &mut buf) {
            // 发起方确认会话后发送保活报文。
            TunnResult::WriteToNetwork(p) => {
                let keepalive = p.to_vec();
                assert!(matches!(server.decapsulate(None, &keepalive, &mut out), TunnResult::Done));
            }
            r => panic!("握手确认失败: {r:?}"),
        }
    }

    /// 只有最小首部的 IPv4/TCP 报文；`options` 非空时放入首部，IHL 相应增大。
    fn ipv4(options: &[u8]) -> Vec<u8> {
        let h = 20 + options.len();
        let total = h + 20;
        let mut b = vec![0u8; total];
        b[0] = 0x40 | (h / 4) as u8;
        feilian_centralnat::packet::put16(&mut b, 2, total as u16);
        b[8] = 64;
        b[9] = 6;
        feilian_centralnat::packet::set_src(&mut b, "169.254.42.1".parse().unwrap());
        feilian_centralnat::packet::set_dst(&mut b, "100.64.0.2".parse().unwrap());
        b[20..h].copy_from_slice(options);
        b[h + 12] = 0x50;
        b[h + 13] = 0x12;
        b
    }

    /// Central 网关回包带 8 字节 `0x7e` 选项（IHL=7）。按 RFC 791 这是合法报文，
    /// 必须完整解密交给 Central 引擎，不能在 WireGuard 层被丢弃。
    #[test]
    fn decapsulates_ipv4_with_and_without_options() {
        let (mut client, mut gateway) = pair();
        handshake(&mut client, &mut gateway);
        let mut wire = vec![0u8; WIRE_BUF];
        let mut plain = vec![0u8; WIRE_BUF];
        for packet in [ipv4(&[]), ipv4(&[0x7e, 8, 10, 99, 0, 1, 0, 0])] {
            let sealed = match gateway.encapsulate(&packet, &mut wire) {
                TunnResult::WriteToNetwork(p) => p.to_vec(),
                r => panic!("加密失败: {r:?}"),
            };
            match client.decapsulate(None, &sealed, &mut plain) {
                TunnResult::WriteToTunnelV4(p, src) => {
                    assert_eq!(p, &packet[..], "IHL {}", packet[0] & 0x0f);
                    assert_eq!(src.to_string(), "169.254.42.1");
                }
                r => panic!("IHL {} 解密失败: {r:?}", packet[0] & 0x0f),
            }
        }
    }

    #[test]
    fn span_locates_the_result_inside_the_buffer() {
        let buf = [0u8; 16];
        assert_eq!(span(buf.as_ptr(), &buf[3..9]), 3..9);
        assert_eq!(span(buf.as_ptr(), &buf[..0]), 0..0);
    }
}
