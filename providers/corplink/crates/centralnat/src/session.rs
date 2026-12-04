//! NAT 会话表。超时遵循 RFC 5382/4787：已建立的 TCP 2 小时 4 分钟，未建立或已关闭的
//! TCP 4 分钟，UDP 2 分钟，ICMP 1 分钟。表满时像 conntrack 的 early drop 一样
//! 先淘汰未建立或已关闭的会话；只有全部是活跃连接时才拒绝新连接。

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use crate::packet::{PROTO_TCP, PROTO_UDP};

/// 会话表容量。每条约 100 字节，满表约 6 MiB。
pub const MAX_SESSIONS: usize = 65536;

const TCP_ESTABLISHED_TIMEOUT: Duration = Duration::from_secs(2 * 3600 + 4 * 60);
const TCP_TRANSITORY_TIMEOUT: Duration = Duration::from_secs(4 * 60);
const UDP_TIMEOUT: Duration = Duration::from_secs(2 * 60);
const ICMP_TIMEOUT: Duration = Duration::from_secs(60);
/// 例行清理过期会话的间隔。
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
/// 表满时一次最多淘汰的会话数，把全表扫描的成本分摊到后续新连接上。
const EVICT_BATCH: usize = MAX_SESSIONS / 64;
/// 表满且无可淘汰会话时，在这段时间内不再重复扫描，直接拒绝。
const FULL_RESCAN_INTERVAL: Duration = Duration::from_millis(100);
/// 端口转换范围 32768–65535。
const PORT_BASE: u16 = 32768;

const TCP_FIN: u8 = 0x01;
const TCP_SYN: u8 = 0x02;
const TCP_RST: u8 = 0x04;
const TCP_ACK: u8 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FlowKey {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub sport: u16,
    pub dport: u16,
    pub proto: u8,
}

impl FlowKey {
    pub fn reverse(self) -> Self {
        FlowKey {
            src: self.dst,
            dst: self.src,
            sport: self.dport,
            dport: self.sport,
            proto: self.proto,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Session {
    pub original: FlowKey,
    pub wire: FlowKey,
    expires: Instant,
    /// 收到过回包（TCP 为带 ACK 的回包）。
    established: bool,
    /// 每个方向的 FIN：bit0 出站，bit1 入站。
    fin: u8,
    closed: bool,
}

impl Session {
    fn touch(&mut self, now: Instant, flags: u8, incoming: bool) {
        if self.original.proto == PROTO_TCP {
            // 复用同一五元组的新连接不继承旧连接的关闭状态。
            if !incoming && flags & (TCP_SYN | TCP_ACK) == TCP_SYN {
                self.fin = 0;
                self.closed = false;
                self.established = false;
            }
            if incoming && flags & TCP_ACK != 0 && flags & TCP_RST == 0 {
                self.established = true;
            }
            if flags & TCP_FIN != 0 {
                self.fin |= if incoming { 2 } else { 1 };
            }
            // 单个 FIN 只是半关闭，响应仍需继续送达。
            self.closed |= flags & TCP_RST != 0 || self.fin == 3;
        } else if incoming {
            self.established = true;
        }
        self.expires = now + self.timeout();
    }

    fn timeout(&self) -> Duration {
        match self.original.proto {
            PROTO_TCP if self.established && !self.closed => TCP_ESTABLISHED_TIMEOUT,
            PROTO_TCP => TCP_TRANSITORY_TIMEOUT,
            PROTO_UDP => UDP_TIMEOUT,
            _ => ICMP_TIMEOUT,
        }
    }

    fn evictable(&self) -> bool {
        self.closed || !self.established
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// 会话表已满且全部是活跃连接。
    Full,
    /// 没有可用的转换端口。
    Ports,
}

pub struct Table {
    /// 以原始五元组为键。
    out: HashMap<FlowKey, Session>,
    /// 以线路回包五元组为键，值为原始五元组。
    inbound: HashMap<FlowKey, FlowKey>,
    next_port: u16,
    last_sweep: Instant,
    last_full_scan: Option<Instant>,
    capacity: usize,
    pub evicted: u64,
}

impl Table {
    pub fn new(now: Instant, capacity: usize) -> Self {
        Table {
            out: HashMap::new(),
            inbound: HashMap::new(),
            next_port: PORT_BASE,
            last_sweep: now,
            last_full_scan: None,
            capacity,
            evicted: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.out.len()
    }

    fn remove(&mut self, k: &FlowKey) {
        if let Some(s) = self.out.remove(k) {
            self.inbound.remove(&s.wire.reverse());
        }
    }

    fn sweep(&mut self, now: Instant) {
        if now.duration_since(self.last_sweep) < SWEEP_INTERVAL {
            return;
        }
        self.out.retain(|_, s| now < s.expires);
        let out = &self.out;
        self.inbound.retain(|_, original| out.contains_key(original));
        self.last_sweep = now;
    }

    /// 表满时腾出空间：先删过期会话，再按到期时间淘汰一批可淘汰会话。
    fn make_room(&mut self, now: Instant) -> bool {
        if matches!(self.last_full_scan, Some(t) if now.duration_since(t) < FULL_RESCAN_INTERVAL) {
            return false;
        }
        let mut candidates: Vec<(Instant, FlowKey)> = Vec::new();
        let mut expired = Vec::new();
        for (k, s) in &self.out {
            if now >= s.expires {
                expired.push(*k);
            } else if s.evictable() {
                candidates.push((s.expires, *k));
            }
        }
        for k in &expired {
            self.remove(k);
        }
        if self.out.len() >= self.capacity {
            if candidates.len() > EVICT_BATCH {
                candidates.select_nth_unstable_by_key(EVICT_BATCH, |c| c.0);
                candidates.truncate(EVICT_BATCH);
            }
            for (_, k) in &candidates {
                self.remove(k);
            }
            self.evicted += candidates.len() as u64;
        }
        let ok = self.out.len() < self.capacity;
        self.last_full_scan = if ok { None } else { Some(now) };
        ok
    }

    pub fn outbound(
        &mut self,
        now: Instant,
        k: FlowKey,
        local: Ipv4Addr,
        nat: Ipv4Addr,
        flags: u8,
    ) -> Result<Session, Refused> {
        self.sweep(now);
        if let Some(s) = self.out.get_mut(&k) {
            if now < s.expires {
                s.touch(now, flags, false);
                return Ok(*s);
            }
            self.remove(&k);
        }
        if self.out.len() >= self.capacity && !self.make_room(now) {
            return Err(Refused::Full);
        }
        let mut wire = FlowKey { src: local, dst: nat, ..k };
        // 本地协议栈可能对不同目标复用同一源端口；这些目标共用一个 NatIP 时，
        // 需要转换端口以保证线路五元组唯一。
        let mut tries = 0;
        while self.inbound.contains_key(&wire.reverse()) {
            if tries > usize::from(u16::MAX - PORT_BASE) {
                return Err(Refused::Ports);
            }
            tries += 1;
            wire.sport = self.next_port;
            self.next_port = self.next_port.checked_add(1).unwrap_or(PORT_BASE);
        }
        let mut s = Session {
            original: k,
            wire,
            expires: now,
            established: false,
            fin: 0,
            closed: false,
        };
        s.touch(now, flags, false);
        self.out.insert(k, s);
        self.inbound.insert(wire.reverse(), k);
        Ok(s)
    }

    /// 查找线路回包对应的会话；`touch` 为 false 时只查询（用于 ICMP 差错）。
    pub fn inbound(&mut self, now: Instant, k: FlowKey, flags: u8, touch: bool) -> Option<Session> {
        self.sweep(now);
        let original = *self.inbound.get(&k)?;
        let s = self.out.get_mut(&original)?;
        if now >= s.expires {
            return None;
        }
        if touch {
            s.touch(now, flags, true);
        }
        Some(*s)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.out.is_empty() && self.inbound.is_empty()
    }
}
