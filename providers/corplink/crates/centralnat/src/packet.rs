//! IPv4 报文的解析、校验和与选项处理。只改写 IP/传输层头部，从不解释应用载荷。

use std::net::Ipv4Addr;

use bytes::BytesMut;

use crate::Error;

/// 飞连请求方向的 IPNats 选项类型（type 127，长度 8：IPv4 逻辑目标 + 2 字节填充）。
pub const OPTION_TYPE: u8 = 0x7f;
/// 网关回包携带的选项类型。
pub const REPLY_OPTION_TYPE: u8 = 0x7e;
/// 选项长度，也是每个映射报文在线路上增加的字节数。
pub const OPTION_SIZE: usize = 8;

pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;

/// 校验 IPv4 头并返回头长。`quoted` 用于 ICMP 差错中被截断引用的报文，
/// 此时总长度允许超过实际字节数。
pub fn header_len(b: &[u8], quoted: bool) -> Result<usize, Error> {
    if b.len() < 20 || b[0] >> 4 != 4 {
        return Err(Error::Packet);
    }
    let h = usize::from(b[0] & 15) * 4;
    let n = usize::from(u16::from_be_bytes([b[2], b[3]]));
    if h < 20 || h > b.len() || n < h || (!quoted && n > b.len()) {
        return Err(Error::Packet);
    }
    if checksum(&b[..h]) != 0 {
        return Err(Error::Packet);
    }
    Ok(h)
}

/// 解析独立报文：校验头部并截掉总长度之后的多余字节。
pub fn parse(b: &mut BytesMut) -> Result<usize, Error> {
    let h = header_len(b, false)?;
    let n = total_len(b);
    b.truncate(n);
    Ok(h)
}

pub fn total_len(b: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([b[2], b[3]]))
}

pub fn src(b: &[u8]) -> Ipv4Addr {
    Ipv4Addr::new(b[12], b[13], b[14], b[15])
}

pub fn dst(b: &[u8]) -> Ipv4Addr {
    Ipv4Addr::new(b[16], b[17], b[18], b[19])
}

pub fn set_src(b: &mut [u8], a: Ipv4Addr) {
    b[12..16].copy_from_slice(&a.octets());
}

pub fn set_dst(b: &mut [u8], a: Ipv4Addr) {
    b[16..20].copy_from_slice(&a.octets());
}

pub fn proto(b: &[u8]) -> u8 {
    b[9]
}

/// MF 或分片偏移非零。
pub fn fragmented(b: &[u8]) -> bool {
    u16::from_be_bytes([b[6], b[7]]) & 0x3fff != 0
}

pub fn dont_fragment(b: &[u8]) -> bool {
    u16::from_be_bytes([b[6], b[7]]) & 0x4000 != 0
}

pub fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

pub fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_be_bytes());
}

fn sum(b: &[u8], mut acc: u64) -> u64 {
    let (pairs, rest) = b.as_chunks::<2>();
    for c in pairs {
        acc += u64::from(u16::from_be_bytes(*c));
    }
    if let [last] = rest {
        acc += u64::from(*last) << 8;
    }
    acc
}

fn fold(mut acc: u64) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

/// RFC 1071 互联网校验和。
pub fn checksum(b: &[u8]) -> u16 {
    fold(sum(b, 0))
}

pub fn fix_ip(b: &mut [u8], h: usize) {
    b[10] = 0;
    b[11] = 0;
    let c = checksum(&b[..h]);
    put16(b, 10, c);
}

/// 校验和字段在传输层头中的偏移；同时检查头部结构。UDP 长度必须与报文一致。
pub fn check_transport(b: &[u8], h: usize) -> Result<usize, Error> {
    let t = &b[h..];
    match proto(b) {
        PROTO_TCP => {
            let off = usize::from(t.get(12).ok_or(Error::Packet)? >> 4) * 4;
            if t.len() < 20 || off < 20 || off > t.len() {
                return Err(Error::Packet);
            }
            Ok(16)
        }
        PROTO_UDP => {
            if t.len() < 8 || usize::from(get16(t, 4)) != t.len() {
                return Err(Error::Packet);
            }
            Ok(6)
        }
        PROTO_ICMP => {
            if t.len() < 8 {
                return Err(Error::Packet);
            }
            Ok(2)
        }
        _ => Err(Error::Packet),
    }
}

/// 重算传输层校验和。飞连扩展把逻辑目标放在 IP 选项中，TCP/UDP 伪首部使用的是
/// 逻辑目标而不是线路上的 NatIP，所以由调用方传入伪首部地址。
/// `preserve_zero_udp` 时保留 IPv4 UDP 的零校验和（表示未计算）。
pub fn fix_transport(
    b: &mut [u8],
    h: usize,
    src: Ipv4Addr,
    dst: Ipv4Addr,
    preserve_zero_udp: bool,
) -> Result<(), Error> {
    let at = check_transport(b, h)?;
    let p = proto(b);
    let t = &mut b[h..];
    if p == PROTO_UDP && preserve_zero_udp && get16(t, 6) == 0 {
        return Ok(());
    }
    t[at] = 0;
    t[at + 1] = 0;
    let c = if p == PROTO_ICMP {
        checksum(t)
    } else {
        let mut acc = sum(&src.octets(), 0);
        acc = sum(&dst.octets(), acc);
        acc += u64::from(p) + t.len() as u64;
        let c = fold(sum(t, acc));
        if p == PROTO_UDP && c == 0 {
            0xffff
        } else {
            c
        }
    };
    put16(t, at, c);
    Ok(())
}

/// 遍历并校验 IP 选项，返回去掉 EOL/填充后的选项字节。
/// `remove_central` 时去掉飞连选项并返回去掉的字节数；`copied_only` 时只保留
/// 复制位为 1 的选项（用于非首片）。
pub fn options(
    b: &[u8],
    h: usize,
    remove_central: bool,
    copied_only: bool,
) -> Result<(Vec<u8>, usize), Error> {
    let mut out = Vec::new();
    let mut removed = 0;
    let mut i = 20;
    while i < h {
        let t = b[i];
        if t == 0 {
            break;
        }
        if t == 1 {
            if !copied_only {
                out.push(t);
            }
            i += 1;
            continue;
        }
        if i + 2 > h {
            return Err(Error::Packet);
        }
        let n = usize::from(b[i + 1]);
        if n < 2 || i + n > h {
            return Err(Error::Packet);
        }
        if t == OPTION_TYPE || t == REPLY_OPTION_TYPE {
            if n != OPTION_SIZE {
                return Err(Error::Packet);
            }
            if remove_central {
                removed += n;
                i += n;
                continue;
            }
        }
        if !copied_only || t & 0x80 != 0 {
            out.extend_from_slice(&b[i..i + n]);
        }
        i += n;
    }
    Ok((out, removed))
}

/// 用 `opts` 替换选项区（按 4 字节补齐），原地移动载荷，返回新头长。
pub fn replace_options(b: &mut BytesMut, h: usize, opts: &[u8]) -> Result<usize, Error> {
    let nh = 20 + ((opts.len() + 3) & !3);
    let total = total_len(b) as isize + nh as isize - h as isize;
    if nh > 60 || total > 65535 || total < nh as isize {
        return Err(Error::Packet);
    }
    let len = b.len();
    if nh > h {
        b.resize(len + nh - h, 0);
        b.copy_within(h..len, nh);
    } else if nh < h {
        b.copy_within(h..len, nh);
        b.truncate(len - (h - nh));
    }
    b[20..20 + opts.len()].copy_from_slice(opts);
    b[20 + opts.len()..nh].fill(0);
    b[0] = 0x40 | (nh / 4) as u8;
    put16(b, 2, total as u16);
    fix_ip(b, nh);
    Ok(nh)
}

/// 追加飞连选项，记录逻辑目标。已有飞连选项时拒绝，避免产生含糊的双重封装。
pub fn add_option(b: &mut BytesMut, h: usize, real: Ipv4Addr) -> Result<usize, Error> {
    let (mut opts, _) = options(b, h, false, false)?;
    let mut i = 0;
    while i < opts.len() {
        match opts[i] {
            OPTION_TYPE | REPLY_OPTION_TYPE => return Err(Error::Packet),
            1 => i += 1,
            _ => i += usize::from(opts[i + 1]),
        }
    }
    let a = real.octets();
    opts.extend_from_slice(&[OPTION_TYPE, OPTION_SIZE as u8, a[0], a[1], a[2], a[3], 0, 0]);
    replace_options(b, h, &opts)
}

/// 去掉飞连选项（请求或回包类型），保留其他选项。返回新头长。
pub fn strip_option(b: &mut BytesMut, h: usize) -> Result<usize, Error> {
    let (opts, removed) = options(b, h, true, false)?;
    if removed == 0 {
        return Ok(h);
    }
    replace_options(b, h, &opts)
}

/// RFC 1624：校验和中 16 位字段由 `old` 改为 `new` 后的增量更新。
/// 用于 ICMP 差错中被截断、无法整体重算的引用传输头。
pub fn adjust_checksum(c: u16, old: u16, new: u16) -> u16 {
    let mut s = u32::from(!c) + u32::from(!old) + u32::from(new);
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}

/// TCP 标志位；非 TCP 或头部不完整时为 0。
pub fn tcp_flags(b: &[u8], h: usize) -> u8 {
    if proto(b) == PROTO_TCP && b.len() >= h + 14 {
        b[h + 13]
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_rfc1071_example() {
        // RFC 1071 4.1 的示例数据，和为 0xddf2。
        let data = [0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
        assert_eq!(checksum(&data), !0xddf2);
        // 奇数长度按尾部补零处理。
        assert_eq!(checksum(&[0xab]), !0xab00);
    }

    #[test]
    fn incremental_update_equals_recompute() {
        let mut data = vec![0x45, 0x00, 0x12, 0x34, 0xde, 0xad, 0xbe, 0xef];
        let c = checksum(&data);
        let old = get16(&data, 4);
        put16(&mut data, 4, 0x0102);
        assert_eq!(adjust_checksum(c, old, 0x0102), checksum(&data));
    }

    #[test]
    fn rejects_malformed_options() {
        let mut b = BytesMut::from(&[0u8; 28][..]);
        b[0] = 0x47;
        put16(&mut b, 2, 28);
        // 长度为 1 的 TLV。
        b[20] = 0x94;
        b[21] = 1;
        fix_ip(&mut b, 28);
        assert!(options(&b, 28, false, false).is_err());
        // 长度不是 8 的飞连选项。
        b[20] = OPTION_TYPE;
        b[21] = 4;
        assert!(options(&b, 28, true, false).is_err());
    }
}
