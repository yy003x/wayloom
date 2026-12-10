//! 飞连 Central 资源的 IPv4 IPNats 报文扩展（移植自 wireguard-go 的 centralnat）。
//!
//! 出站：发往 Central 网段的报文改写为发往网关分配的 NatIP，并在 IP 选项（type 0x7f）中
//! 携带逻辑目标；入站：网关回包（选项 type 0x7e）还原为原始目标的地址与端口。
//! 只处理 IP/传输层头部，从不解释应用载荷。状态只属于一次 VPN 连接，重连即丢弃。

mod fragment;
pub mod packet;
mod session;

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::str::FromStr;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use bytes::BytesMut;

pub use packet::OPTION_SIZE;
pub use session::MAX_SESSIONS;

use fragment::Reassembler;
use packet::{get16, put16, PROTO_ICMP, PROTO_TCP, PROTO_UDP};
use session::{FlowKey, Refused, Table};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("无效或不支持的 Central IPv4 报文")]
    Packet,
    #[error("目标不在原始 VPN 路由范围内")]
    NotAllowed,
    #[error("Central 会话表已满")]
    Full,
    #[error("Central 可用源端口已耗尽")]
    Ports,
    #[error("{0}")]
    Config(String),
}

/// 一组 Central 网段与网关分配的 NatIP。
#[derive(Clone, Debug, Default)]
pub struct Mapping {
    pub ips: Vec<String>,
    pub nat_ip: String,
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub mappings: Vec<Mapping>,
    /// 原始目标策略（未加入仅用于传输的 NatIP 路由）。
    pub allowed_ips: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Prefix {
    addr: u32,
    bits: u8,
}

impl Prefix {
    fn parse(raw: &str) -> Option<Prefix> {
        let (addr, bits) = match raw.split_once('/') {
            Some((a, b)) => (Ipv4Addr::from_str(a).ok()?, b.parse().ok()?),
            None => (Ipv4Addr::from_str(raw).ok()?, 32),
        };
        if bits > 32 {
            return None;
        }
        Some(Prefix { addr: u32::from(addr) & mask(bits), bits })
    }

    fn contains(&self, a: Ipv4Addr) -> bool {
        u32::from(a) & mask(self.bits) == self.addr
    }
}

fn mask(bits: u8) -> u32 {
    if bits == 0 {
        0
    } else {
        u32::MAX << (32 - bits)
    }
}

/// 计数指标，供授权页 /metrics 暴露。
#[derive(Default)]
struct Counters {
    refused: AtomicU64,
    reset_sent: AtomicU64,
    denied: AtomicU64,
    invalid: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub sessions: usize,
    pub evicted: u64,
    /// 因会话表满或端口耗尽被拒绝的新连接。
    pub refused: u64,
    /// 拒绝 TCP 新连接时注入的 RST。
    pub reset_sent: u64,
    /// 目标不在原始 VPN 路由范围内而被丢弃的报文。
    pub denied: u64,
    /// 格式错误或不支持而被丢弃的报文。
    pub invalid: u64,
}

/// `Engine::outgoing` 的结果。
#[derive(Debug)]
pub enum Verdict {
    /// 发往隧道。
    Forward(BytesMut),
    /// 写回本地协议栈（例如拒绝新连接时的 RST）。
    Reply(BytesMut),
    /// 分片已缓存，等待其余分片。
    Pending,
}

struct State {
    table: Table,
    tx_fragments: Reassembler,
    rx_fragments: Reassembler,
}

pub struct Engine {
    routes: Vec<(Prefix, Ipv4Addr)>,
    nat_ips: HashSet<Ipv4Addr>,
    local: Ipv4Addr,
    allowed: Vec<Prefix>,
    state: Mutex<State>,
    counters: Counters,
}

impl Engine {
    pub fn new(local: Option<Ipv4Addr>, config: &Config) -> Result<Engine, Error> {
        Self::with_capacity(local, config, MAX_SESSIONS)
    }

    pub(crate) fn with_capacity(
        local: Option<Ipv4Addr>,
        config: &Config,
        capacity: usize,
    ) -> Result<Engine, Error> {
        let mut allowed = Vec::new();
        for raw in &config.allowed_ips {
            // IPv6 路由与 IPv4 NAT 无关。
            if raw.contains(':') {
                continue;
            }
            allowed.push(
                Prefix::parse(raw).ok_or_else(|| Error::Config(format!("无效的原始目标路由 {raw:?}")))?,
            );
        }
        let mut routes: Vec<(Prefix, Ipv4Addr)> = Vec::new();
        let mut nat_ips = HashSet::new();
        for m in &config.mappings {
            // 空网段列表是 DNS/默认 NAT 条目，不是全匹配路由。
            if m.ips.is_empty() {
                continue;
            }
            let nat = Ipv4Addr::from_str(&m.nat_ip)
                .ok()
                .filter(|n| !n.is_unspecified() && !n.is_multicast())
                .ok_or_else(|| Error::Config(format!("无效的 Central NAT 地址 {:?}", m.nat_ip)))?;
            for raw in &m.ips {
                if raw.contains(':') {
                    return Err(Error::Config(format!("Central IPNats 暂不支持 IPv6 网段 {raw:?}")));
                }
                let p = Prefix::parse(raw)
                    .ok_or_else(|| Error::Config(format!("无效的 Central 网段 {raw:?}")))?;
                if let Some((_, previous)) = routes.iter().find(|(q, _)| *q == p) {
                    if *previous != nat {
                        return Err(Error::Config(format!("Central 网段 {raw} 对应多个 NAT 地址")));
                    }
                    continue;
                }
                routes.push((p, nat));
                nat_ips.insert(nat);
            }
        }
        let local = match local {
            Some(local) => local,
            None if routes.is_empty() => Ipv4Addr::UNSPECIFIED,
            None => return Err(Error::Config("Central IPNats 需要 IPv4 隧道地址".into())),
        };
        // 最长前缀优先。
        routes.sort_by_key(|r| std::cmp::Reverse(r.0.bits));
        let now = Instant::now();
        Ok(Engine {
            routes,
            nat_ips,
            local,
            allowed,
            state: Mutex::new(State {
                table: Table::new(now, capacity),
                tx_fragments: Reassembler::default(),
                rx_fragments: Reassembler::default(),
            }),
            counters: Counters::default(),
        })
    }

    pub fn enabled(&self) -> bool {
        !self.routes.is_empty()
    }

    fn lookup(&self, a: Ipv4Addr) -> Option<Ipv4Addr> {
        self.routes.iter().find(|(p, _)| p.contains(a)).map(|(_, nat)| *nat)
    }

    pub fn stats(&self) -> Stats {
        let state = self.state.lock().unwrap();
        Stats {
            sessions: state.table.len(),
            evicted: state.table.evicted,
            refused: self.counters.refused.load(Ordering::Relaxed),
            reset_sent: self.counters.reset_sent.load(Ordering::Relaxed),
            denied: self.counters.denied.load(Ordering::Relaxed),
            invalid: self.counters.invalid.load(Ordering::Relaxed),
        }
    }

    fn count<T>(&self, r: Result<T, Error>) -> Result<T, Error> {
        if let Err(e) = &r {
            let c = match e {
                Error::NotAllowed => &self.counters.denied,
                Error::Packet => &self.counters.invalid,
                Error::Full | Error::Ports => &self.counters.refused,
                Error::Config(_) => return r,
            };
            c.fetch_add(1, Ordering::Relaxed);
        }
        r
    }

    /// 本地协议栈 → 隧道。未映射的流量原样放行。
    pub fn outgoing(&self, b: BytesMut) -> Result<Verdict, Error> {
        self.outgoing_at(b, Instant::now())
    }

    pub(crate) fn outgoing_at(&self, b: BytesMut, now: Instant) -> Result<Verdict, Error> {
        let r = self.translate_out(b, now);
        if let Ok(Verdict::Reply(_)) = &r {
            self.counters.refused.fetch_add(1, Ordering::Relaxed);
            self.counters.reset_sent.fetch_add(1, Ordering::Relaxed);
        }
        self.count(r)
    }

    fn translate_out(&self, mut b: BytesMut, now: Instant) -> Result<Verdict, Error> {
        if !self.enabled() || b.is_empty() || b[0] >> 4 != 4 {
            return Ok(Verdict::Forward(b));
        }
        let mut h = packet::parse(&mut b)?;
        let dst = packet::dst(&b);
        if !self.allowed.iter().any(|p| p.contains(dst)) {
            return Err(Error::NotAllowed);
        }
        let Some(nat) = self.lookup(dst) else {
            return Ok(Verdict::Forward(b));
        };
        let mut state = self.state.lock().unwrap();
        if packet::fragmented(&b) {
            match state.tx_fragments.add(&b, h, now)? {
                Some(full) => {
                    b = full;
                    h = packet::header_len(&b, false)?;
                }
                None => return Ok(Verdict::Pending),
            }
        }
        let k = flow_key(&b, h)?;
        // 安装会话前先校验传输层结构。
        packet::check_transport(&b, h)?;
        let flags = packet::tcp_flags(&b, h);
        let s = match state.table.outbound(now, k, self.local, nat, flags) {
            Ok(s) => s,
            Err(refused) => {
                drop(state);
                if k.proto == PROTO_TCP && flags & 0x04 == 0 {
                    return Ok(Verdict::Reply(reset_for(&b, h)));
                }
                return Err(match refused {
                    Refused::Full => Error::Full,
                    Refused::Ports => Error::Ports,
                });
            }
        };
        drop(state);
        let h = packet::add_option(&mut b, h, k.dst)?;
        packet::set_src(&mut b, s.wire.src);
        packet::set_dst(&mut b, s.wire.dst);
        if k.proto == PROTO_ICMP {
            put16(&mut b, h + 4, s.wire.sport);
        } else {
            put16(&mut b, h, s.wire.sport);
        }
        // 伪首部使用逻辑目标。
        packet::fix_transport(&mut b, h, s.wire.src, k.dst, true)?;
        packet::fix_ip(&mut b, h);
        Ok(Verdict::Forward(b))
    }

    /// 隧道 → 本地协议栈。返回 `None` 表示分片尚未到齐。
    pub fn incoming(&self, b: BytesMut) -> Result<Option<BytesMut>, Error> {
        self.incoming_at(b, Instant::now())
    }

    pub(crate) fn incoming_at(&self, b: BytesMut, now: Instant) -> Result<Option<BytesMut>, Error> {
        let r = self.translate_in(b, now);
        self.count(r)
    }

    fn translate_in(&self, mut b: BytesMut, now: Instant) -> Result<Option<BytesMut>, Error> {
        if !self.enabled() || b.is_empty() || b[0] >> 4 != 4 {
            return Ok(Some(b));
        }
        let mut h = packet::parse(&mut b)?;
        if !self.nat_ips.contains(&packet::src(&b)) && packet::proto(&b) != PROTO_ICMP {
            return Ok(Some(b));
        }
        let mut state = self.state.lock().unwrap();
        if packet::fragmented(&b) {
            match state.rx_fragments.add(&b, h, now)? {
                Some(full) => {
                    b = full;
                    h = packet::header_len(&b, false)?;
                }
                None => return Ok(None),
            }
        }
        if packet::proto(&b) == PROTO_ICMP && b.len() >= h + 8 && matches!(b[h], 3 | 11 | 12) {
            return self.icmp_error(&mut state.table, b, h, now).map(Some);
        }
        let k = flow_key(&b, h)?;
        let Some(s) = state.table.inbound(now, k, packet::tcp_flags(&b, h), true) else {
            log::debug!(
                "central: 入站报文没有匹配会话（src={} dst={} sport={} dport={} proto={}）",
                k.src,
                k.dst,
                k.sport,
                k.dport,
                k.proto
            );
            return Ok(Some(b));
        };
        drop(state);
        let h = packet::strip_option(&mut b, h)?;
        packet::set_src(&mut b, s.original.dst);
        packet::set_dst(&mut b, s.original.src);
        if k.proto == PROTO_ICMP {
            put16(&mut b, h + 4, s.original.sport);
        } else {
            put16(&mut b, h + 2, s.original.sport);
        }
        packet::fix_transport(&mut b, h, s.original.dst, s.original.src, true)?;
        packet::fix_ip(&mut b, h);
        Ok(Some(b))
    }

    /// 还原 ICMP 差错（不可达、超时、参数问题）中引用的原始报文。无法识别的差错原样放行。
    fn icmp_error(&self, table: &mut Table, b: BytesMut, h: usize, now: Instant) -> Result<BytesMut, Error> {
        let quoted_at = h + 8;
        let Ok(qh) = packet::header_len(&b[quoted_at..], true) else {
            return Ok(b);
        };
        let q = &b[quoted_at..];
        if packet::fragmented(q) && get16(q, 6) & 0x1fff != 0 {
            return Ok(b);
        }
        let Ok(k) = flow_key(q, qh) else {
            return Ok(b);
        };
        let Some(s) = table.inbound(now, k.reverse(), 0, false) else {
            return Ok(b);
        };
        let kind = b[h];
        let mut quote = BytesMut::from(&b[quoted_at..]);
        // 参数问题的指针指向引用的 IP 头；保留选项，指针才能继续指向线路上被拒绝的字段。
        let qh = if kind != 12 { packet::strip_option(&mut quote, qh)? } else { qh };
        packet::set_src(&mut quote, s.original.src);
        packet::set_dst(&mut quote, s.original.dst);
        // 引用的 TCP/UDP 校验和本就基于逻辑目标，只需增量还原源地址与端口的变化。
        let cs = match k.proto {
            PROTO_UDP => 6,
            PROTO_ICMP => 2,
            _ => 16,
        };
        let t = &mut quote[qh..];
        if t.len() >= cs + 2 {
            let mut c = get16(t, cs);
            if k.proto != PROTO_UDP || c != 0 {
                c = packet::adjust_checksum(c, s.wire.sport, s.original.sport);
                if k.proto != PROTO_ICMP {
                    let (a, z) = (s.wire.src.octets(), s.original.src.octets());
                    for i in [0, 2] {
                        c = packet::adjust_checksum(
                            c,
                            u16::from_be_bytes([a[i], a[i + 1]]),
                            u16::from_be_bytes([z[i], z[i + 1]]),
                        );
                    }
                }
                if k.proto == PROTO_UDP && c == 0 {
                    c = 0xffff;
                }
                put16(t, cs, c);
            }
        }
        if t.len() >= 6 && k.proto == PROTO_ICMP {
            put16(t, 4, s.original.sport);
        } else if t.len() >= 2 && k.proto != PROTO_ICMP {
            put16(t, 0, s.original.sport);
        }
        packet::fix_ip(&mut quote, qh);
        let mut out = BytesMut::with_capacity(quoted_at + quote.len());
        out.extend_from_slice(&b[..quoted_at]);
        out.extend_from_slice(&quote);
        if packet::src(&out) == s.wire.dst {
            packet::set_src(&mut out, s.original.dst);
        }
        packet::set_dst(&mut out, s.original.src);
        if out[h] == 3 && out[h + 1] == 4 {
            let mtu = get16(&out, h + 6);
            if usize::from(mtu) > OPTION_SIZE {
                put16(&mut out, h + 6, mtu - OPTION_SIZE as u16);
            }
        }
        let len = out.len() as u16;
        put16(&mut out, 2, len);
        packet::fix_ip(&mut out, h);
        out[h + 2] = 0;
        out[h + 3] = 0;
        let c = packet::checksum(&out[h..]);
        put16(&mut out, h + 2, c);
        Ok(out)
    }
}

fn flow_key(b: &[u8], h: usize) -> Result<FlowKey, Error> {
    let t = &b[h..];
    let mut k = FlowKey {
        src: packet::src(b),
        dst: packet::dst(b),
        sport: 0,
        dport: 0,
        proto: packet::proto(b),
    };
    match k.proto {
        PROTO_TCP | PROTO_UDP => {
            if t.len() < 4 {
                return Err(Error::Packet);
            }
            k.sport = get16(t, 0);
            k.dport = get16(t, 2);
        }
        PROTO_ICMP => {
            if t.len() < 8 {
                return Err(Error::Packet);
            }
            match t[0] {
                8 => k.sport = get16(t, 4),
                0 => k.dport = get16(t, 4),
                _ => return Err(Error::Packet),
            }
        }
        _ => return Err(Error::Packet),
    }
    Ok(k)
}

/// 为被拒绝的 TCP 报文构造 RST（RFC 9293 3.10.7.1），由原目标发回本地协议栈，
/// 让 connect() 立即以 ECONNREFUSED 失败，而不是等待超时。
fn reset_for(b: &[u8], h: usize) -> BytesMut {
    let t = &b[h..];
    let flags = t[13];
    let seq = u32::from_be_bytes([t[4], t[5], t[6], t[7]]);
    let ack = u32::from_be_bytes([t[8], t[9], t[10], t[11]]);
    let data = t.len() - usize::from(t[12] >> 4) * 4;
    let mut r = BytesMut::zeroed(40);
    r[0] = 0x45;
    put16(&mut r, 2, 40);
    r[8] = 64;
    r[9] = PROTO_TCP;
    packet::set_src(&mut r, packet::dst(b));
    packet::set_dst(&mut r, packet::src(b));
    r[20..22].copy_from_slice(&t[2..4]);
    r[22..24].copy_from_slice(&t[0..2]);
    r[32] = 0x50;
    if flags & 0x10 != 0 {
        // 对方带 ACK：RST 的序号取其确认号。
        r[24..28].copy_from_slice(&ack.to_be_bytes());
        r[33] = 0x04;
    } else {
        let syn_fin = u32::from(flags & 0x02 != 0) + u32::from(flags & 0x01 != 0);
        let ack = seq.wrapping_add(data as u32 + syn_fin);
        r[28..32].copy_from_slice(&ack.to_be_bytes());
        r[33] = 0x14;
    }
    packet::fix_ip(&mut r, 20);
    let (src, dst) = (packet::src(&r), packet::dst(&r));
    packet::fix_transport(&mut r, 20, src, dst, false).expect("well-formed RST");
    r
}

/// 设备层适配：在线路 MTU 内收发，负责 DF 报文的 PMTU 反馈和非 DF 报文的分片。
pub struct Adapter {
    engine: Engine,
    wire_mtu: usize,
    fragment_id: AtomicU16,
}

/// `Adapter::egress` 产生的报文。
#[derive(Debug)]
pub enum Egress {
    Wire(BytesMut),
    Local(BytesMut),
}

impl Adapter {
    pub fn new(engine: Engine, wire_mtu: usize) -> Self {
        Adapter { engine, wire_mtu, fragment_id: AtomicU16::new(0) }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// 本地协议栈读出的一个报文 → 零到多个线路报文或回写报文，追加到 `out`。
    /// 无法翻译的报文被丢弃并计入指标。
    pub fn egress(&self, b: BytesMut, out: &mut Vec<Egress>) {
        if !self.engine.enabled() {
            out.push(Egress::Wire(b));
            return;
        }
        // 保留原始头部，翻译后超出 MTU 时用于构造 ICMP 引用。
        let mut quote = [0u8; 68];
        let quote_len = b.len().min(quote.len());
        quote[..quote_len].copy_from_slice(&b[..quote_len]);
        let b = match self.engine.outgoing(b) {
            Ok(Verdict::Forward(b)) => b,
            Ok(Verdict::Reply(r)) => {
                out.push(Egress::Local(r));
                return;
            }
            Ok(Verdict::Pending) | Err(_) => return,
        };
        if b.len() <= self.wire_mtu || b[0] >> 4 != 4 {
            out.push(Egress::Wire(b));
            return;
        }
        let Ok(h) = packet::header_len(&b, false) else { return };
        if packet::dont_fragment(&b) {
            let original = &quote[..quote_len];
            if let Ok(qh) = packet::header_len(original, true) {
                let mtu = (self.wire_mtu - OPTION_SIZE) as u16;
                out.push(Egress::Local(fragment::mtu_error(original, qh, mtu)));
            }
            return;
        }
        // 翻译可能把不同目标合并到同一 NatIP，因此重新分配分片 ID。
        let mut b = b;
        let id = self.fragment_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        put16(&mut b, 4, id);
        packet::fix_ip(&mut b, h);
        if let Ok(parts) = fragment::split(&b, h, self.wire_mtu) {
            out.extend(parts.into_iter().map(Egress::Wire));
        }
    }

    /// 隧道收到的一个报文 → 写回本地协议栈的报文。
    pub fn ingress(&self, b: BytesMut) -> Option<BytesMut> {
        self.engine.incoming(b).ok().flatten()
    }
}

#[cfg(test)]
mod tests;
