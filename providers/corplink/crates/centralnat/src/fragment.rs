//! IPv4 分片重组与分片。翻译前先重组，乱序分片才不会丢失传输层五元组；
//! 存储有上限，经过认证但格式错误的对端流量也无法耗尽内存。

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::BytesMut;

use crate::packet::{self, fix_ip, get16, put16};
use crate::Error;

const FRAGMENT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ASSEMBLIES: usize = 128;
const MAX_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    src: Ipv4Addr,
    dst: Ipv4Addr,
    id: u16,
    proto: u8,
}

struct Piece {
    at: usize,
    data: Vec<u8>,
}

struct Assembly {
    header: Option<Vec<u8>>,
    pieces: Vec<Piece>,
    /// 末片确定的载荷总长。
    end: Option<usize>,
    size: usize,
    /// 各分片出现过的 ECN 码点（按位记录）。
    ecn: u8,
    expires: Instant,
}

#[derive(Default)]
pub struct Reassembler {
    entries: HashMap<Key, Assembly>,
    size: usize,
}

impl Reassembler {
    fn remove(&mut self, k: &Key) {
        if let Some(a) = self.entries.remove(k) {
            self.size -= a.size;
        }
    }

    #[cfg(test)]
    pub fn stored_bytes(&self) -> usize {
        self.size
    }

    #[cfg(test)]
    pub fn assemblies(&self) -> usize {
        self.entries.len()
    }

    /// 加入一个分片；返回 `Some` 时为完整报文，`None` 表示仍在等待其余分片
    /// （或重复分片）。
    pub fn add(&mut self, b: &[u8], h: usize, now: Instant) -> Result<Option<BytesMut>, Error> {
        if !self.entries.is_empty() {
            let expired: Vec<Key> = self
                .entries
                .iter()
                .filter(|(_, a)| now >= a.expires)
                .map(|(k, _)| *k)
                .collect();
            for k in expired {
                self.remove(&k);
            }
        }
        let flags = get16(b, 6);
        let at = usize::from(flags & 0x1fff) * 8;
        let more = flags & 0x2000 != 0;
        let body = &b[h..];
        if body.is_empty() || (more && !body.len().is_multiple_of(8)) || at + body.len() > 65515 || flags & 0x4000 != 0 {
            return Err(Error::Packet);
        }
        let k = Key {
            src: packet::src(b),
            dst: packet::dst(b),
            id: get16(b, 4),
            proto: packet::proto(b),
        };
        if !self.entries.contains_key(&k) {
            if self.entries.len() >= MAX_ASSEMBLIES {
                return Err(Error::Packet);
            }
            self.entries.insert(
                k,
                Assembly {
                    header: None,
                    pieces: Vec::new(),
                    end: None,
                    size: 0,
                    ecn: 0,
                    expires: now + FRAGMENT_TIMEOUT,
                },
            );
        }
        let end = at + body.len();
        let a = self.entries.get_mut(&k).expect("inserted above");
        let mut bad = matches!(a.end, Some(e) if end > e || (!more && end != e));
        a.ecn |= 1 << (b[1] & 3);
        // 不可把 Not-ECT 与 ECT/CE 分片混合重组（RFC 3168 5.3）。
        bad |= a.ecn & 1 != 0 && a.ecn != 1;
        if !bad {
            for old in &a.pieces {
                if at == old.at && body == old.data.as_slice() {
                    return Ok(None);
                }
                let overlap = at < old.at + old.data.len() && end > old.at;
                if overlap || (!more && old.at + old.data.len() > end) {
                    bad = true;
                    break;
                }
            }
        }
        if bad || self.size + body.len() + h > MAX_BYTES {
            self.remove(&k);
            return Err(Error::Packet);
        }
        if at == 0 {
            a.header = Some(b[..h].to_vec());
            a.size += h;
            self.size += h;
        }
        if !more {
            a.end = Some(end);
        }
        a.pieces.push(Piece { at, data: body.to_vec() });
        a.size += body.len();
        self.size += body.len();
        let (Some(header), Some(total)) = (&a.header, a.end) else {
            return Ok(None);
        };
        a.pieces.sort_by_key(|p| p.at);
        let mut n = 0;
        for p in &a.pieces {
            if p.at != n {
                return Ok(None);
            }
            n += p.data.len();
        }
        if n != total {
            return Ok(None);
        }
        if header.len() + n > 65535 {
            self.remove(&k);
            return Err(Error::Packet);
        }
        let mut out = BytesMut::with_capacity(header.len() + n);
        out.extend_from_slice(header);
        for p in &a.pieces {
            out.extend_from_slice(&p.data);
        }
        out[1] &= !3;
        out[1] |= if a.ecn & 8 != 0 {
            3
        } else if a.ecn & 4 != 0 {
            2
        } else if a.ecn & 2 != 0 {
            1
        } else {
            0
        };
        let len = out.len() as u16;
        put16(&mut out, 2, len);
        put16(&mut out, 6, 0);
        let hl = header.len();
        fix_ip(&mut out, hl);
        self.remove(&k);
        Ok(Some(out))
    }
}

/// 按 `mtu` 分片。遵循 IPv4 选项的复制位：飞连选项只属于首片，
/// 远端在使用前会先完成重组。
pub fn split(b: &[u8], h: usize, mtu: usize) -> Result<Vec<BytesMut>, Error> {
    if b.len() <= mtu {
        return Ok(vec![BytesMut::from(b)]);
    }
    if packet::dont_fragment(b) {
        return Err(Error::Packet);
    }
    let (copied, _) = packet::options(b, h, false, true)?;
    let mut later = BytesMut::from(&b[..h]);
    let later_h = packet::replace_options(&mut later, h, &copied)?;
    let mut result = Vec::new();
    let mut offset = 0;
    while offset < b.len() - h {
        let header: &[u8] = if offset == 0 { &b[..h] } else { &later[..later_h] };
        let n = (mtu.saturating_sub(header.len())) & !7;
        if n < 8 {
            return Err(Error::Packet);
        }
        let left = b.len() - h - offset;
        let n = n.min(left);
        let mut f = BytesMut::with_capacity(header.len() + n);
        f.extend_from_slice(header);
        f.extend_from_slice(&b[h + offset..h + offset + n]);
        let mut flags = (offset / 8) as u16;
        if n < left {
            flags |= 0x2000;
        }
        put16(&mut f, 6, flags);
        let len = f.len() as u16;
        put16(&mut f, 2, len);
        let hl = header.len();
        fix_ip(&mut f, hl);
        result.push(f);
        offset += n;
    }
    Ok(result)
}

/// 构造 ICMP “需要分片”（type 3 code 4），由原目标发回原源，携带可用的 `mtu`。
pub fn mtu_error(b: &[u8], h: usize, mtu: u16) -> BytesMut {
    let n = (h + 8).min(b.len());
    let mut e = BytesMut::zeroed(28 + n);
    e[0] = 0x45;
    e[8] = 64;
    e[9] = packet::PROTO_ICMP;
    let len = e.len() as u16;
    put16(&mut e, 2, len);
    packet::set_src(&mut e, packet::dst(b));
    packet::set_dst(&mut e, packet::src(b));
    e[20] = 3;
    e[21] = 4;
    put16(&mut e, 26, mtu);
    e[28..].copy_from_slice(&b[..n]);
    fix_ip(&mut e, 20);
    let c = packet::checksum(&e[20..]);
    put16(&mut e, 22, c);
    e
}
