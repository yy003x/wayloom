//! 行为规格移植自 wireguard-go centralnat 的 nat_test.go 与 lifecycle_test.go，
//! 并补充会话表（P0-1）的淘汰与拒绝语义。

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::BytesMut;

use super::fragment::{self, Reassembler};
use super::packet::{self, checksum, fix_ip, get16, put16, replace_options, strip_option, OPTION_TYPE};
use super::*;

const CLIENT: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 2);
const TARGET: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 42);
const TARGET2: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 43);
const NAT_IP: Ipv4Addr = Ipv4Addr::new(169, 254, 42, 1);

// 独立计算的 IPv4/TCP 向量。线路向量包含官方客户端中观察到的选项布局
// （type 127，长度 8，IPv4 地址，0,0）。
const ORIGINAL_HEX: &str = "45000032007b4000400613df64400002c000022a9c400016123456780000000050021000f00f00005353482d7465737400ff";
const WIRE_HEX: &str = "4700003a007b40004006bece64400002a9fe2a017f08c000022a00009c400016123456780000000050021000f00f00005353482d7465737400ff";

const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const ACK: u8 = 0x10;
const SYN_ACK: u8 = 0x12;
const FIN_ACK: u8 = 0x11;

fn decode(s: &str) -> BytesMut {
    let bytes: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect();
    BytesMut::from(&bytes[..])
}

fn config() -> Config {
    Config {
        mappings: vec![Mapping { ips: vec!["192.0.2.0/24".into()], nat_ip: NAT_IP.to_string() }],
        allowed_ips: vec!["0.0.0.0/0".into()],
    }
}

fn engine() -> Engine {
    Engine::new(Some(CLIENT), &config()).unwrap()
}

fn tcp(src: Ipv4Addr, dst: Ipv4Addr, sp: u16, dp: u16, payload: &[u8]) -> BytesMut {
    tcp_flags(src, dst, sp, dp, payload, ACK)
}

fn tcp_flags(src: Ipv4Addr, dst: Ipv4Addr, sp: u16, dp: u16, payload: &[u8], flags: u8) -> BytesMut {
    let mut b = BytesMut::zeroed(40 + payload.len());
    b[0] = 0x45;
    b[8] = 64;
    b[9] = 6;
    b[32] = 0x50;
    b[33] = flags;
    let len = b.len() as u16;
    put16(&mut b, 2, len);
    put16(&mut b, 4, 321);
    packet::set_src(&mut b, src);
    packet::set_dst(&mut b, dst);
    put16(&mut b, 20, sp);
    put16(&mut b, 22, dp);
    b[40..].copy_from_slice(payload);
    fix_ip(&mut b, 20);
    packet::fix_transport(&mut b, 20, src, dst, false).unwrap();
    b
}

fn forward(v: Result<Verdict, Error>) -> BytesMut {
    match v.unwrap() {
        Verdict::Forward(b) => b,
        other => panic!("期望转发，得到 {other:?}"),
    }
}

fn assert_checksums(b: &[u8]) {
    let h = packet::header_len(b, false).unwrap();
    assert_eq!(checksum(&b[..h]), 0, "IP 校验和错误");
    match packet::proto(b) {
        6 | 17 => {
            let mut x = BytesMut::from(b);
            packet::fix_transport(&mut x, h, packet::src(b), packet::dst(b), true).unwrap();
            assert_eq!(&x[..], b, "传输层校验和错误");
        }
        _ => assert_eq!(checksum(&b[h..]), 0, "ICMP 校验和错误"),
    }
}

fn wire_sport(b: &[u8]) -> u16 {
    let h = packet::header_len(b, false).unwrap();
    get16(b, h)
}

#[test]
fn wire_vector() {
    let e = engine();
    let mut b = forward(e.outgoing(decode(ORIGINAL_HEX)));
    assert_eq!(b, decode(WIRE_HEX), "报文与独立向量不同");
    // TCP 校验和仍对原始目标有效，而不是 NatIP。
    let h = packet::header_len(&b, false).unwrap();
    packet::set_dst(&mut b, TARGET);
    fix_ip(&mut b, h);
    assert_checksums(&b);
}

#[test]
fn reply_and_port_collision() {
    let e = engine();
    let mut ports = std::collections::HashSet::new();
    for dst in [TARGET, TARGET2] {
        let b = forward(e.outgoing(tcp(CLIENT, dst, 40000, 22, b"SSH-2.0\r\n")));
        let port = wire_sport(&b);
        assert!(ports.insert(port), "不同原始目标的 NAT 五元组发生冲突");
        let reply = tcp(NAT_IP, CLIENT, 22, port, b"opaque payload\x00\xff");
        let restored = e.incoming(reply).unwrap().unwrap();
        assert_eq!(restored, tcp(dst, CLIENT, 22, 40000, b"opaque payload\x00\xff"), "回包还原错误");
        assert_checksums(&restored);
    }
}

#[test]
fn server_reply_option() {
    let e = engine();
    forward(e.outgoing(tcp(CLIENT, TARGET, 40000, 22, b"")));
    let payload = b"SSH-2.0-test\r\n";
    // 真实网关回包携带 0x7e，请求携带 0x7f。另加一个无关的复制选项，检查只去掉飞连选项。
    let mut reply = tcp(NAT_IP, CLIENT, 22, 40000, payload);
    replace_options(&mut reply, 20, &[0x94, 4, 0, 0, 0x7e, 8, 192, 0, 2, 42, 0, 0]).unwrap();
    let restored = e.incoming(reply).unwrap().unwrap();
    let mut want = tcp(TARGET, CLIENT, 22, 40000, payload);
    replace_options(&mut want, 20, &[0x94, 4, 0, 0]).unwrap();
    assert_eq!(restored, want, "服务端回包选项未正确去除");
    assert_checksums(&restored);
}

#[test]
fn unmapped_and_original_destination_policy() {
    let config = Config {
        mappings: config().mappings,
        allowed_ips: vec![format!("{TARGET}/32"), "198.51.100.0/24".into()],
    };
    let e = Engine::new(Some(CLIENT), &config).unwrap();
    for dst in [NAT_IP, TARGET2] {
        assert_eq!(e.outgoing(tcp(CLIENT, dst, 40000, 22, b"")).unwrap_err(), Error::NotAllowed, "目标 {dst} 绕过了原始路由限制");
    }
    let b = tcp(CLIENT, Ipv4Addr::new(198, 51, 100, 5), 40000, 80, b"");
    assert_eq!(forward(e.outgoing(b.clone())), b, "未映射流量发生改变");
    forward(e.outgoing(decode(ORIGINAL_HEX)));
    assert_eq!(e.stats().denied, 2);
}

#[test]
fn config_and_longest_prefix() {
    let config = Config {
        mappings: vec![
            Mapping { ips: vec!["192.0.2.0/24".into()], nat_ip: "169.254.1.1".into() },
            Mapping { ips: vec![TARGET.to_string()], nat_ip: NAT_IP.to_string() },
            Mapping { ips: vec![], nat_ip: "ignored".into() },
            Mapping { ips: vec![TARGET.to_string()], nat_ip: NAT_IP.to_string() },
        ],
        allowed_ips: vec!["0.0.0.0/0".into()],
    };
    let e = Engine::new(Some(CLIENT), &config).unwrap();
    assert_eq!(e.lookup(TARGET), Some(NAT_IP), "未匹配最长前缀");
    let conflicting = Config {
        mappings: vec![
            Mapping { ips: vec!["192.0.2.0/24".into()], nat_ip: "169.254.1.1".into() },
            Mapping { ips: vec!["192.0.2.0/24".into()], nat_ip: "169.254.1.2".into() },
        ],
        allowed_ips: vec![],
    };
    assert!(Engine::new(Some(CLIENT), &conflicting).is_err(), "接受了相互矛盾的映射");
    let bad = Config { mappings: vec![Mapping { ips: vec!["bad".into()], nat_ip: NAT_IP.to_string() }], allowed_ips: vec![] };
    assert!(Engine::new(Some(CLIENT), &bad).is_err(), "接受了无效网段");
    let v6 = Config { mappings: vec![Mapping { ips: vec!["fd00::/8".into()], nat_ip: NAT_IP.to_string() }], allowed_ips: vec![] };
    assert!(Engine::new(Some(CLIENT), &v6).is_err(), "接受了 IPv6 网段");
    assert!(Engine::new(None, &config).is_err(), "没有 IPv4 隧道地址时启用了映射");
    // 没有映射时不需要 IPv4 地址，且所有报文原样通过。
    let e = Engine::new(None, &Config::default()).unwrap();
    assert!(!e.enabled());
    let b = tcp(CLIENT, TARGET, 1, 2, b"x");
    assert_eq!(forward(e.outgoing(b.clone())), b);
}

#[test]
fn fragment_reordering_and_copied_options() {
    let e = engine();
    let b = forward(e.outgoing(tcp(CLIENT, TARGET, 40000, 22, &[0xa5; 2500])));
    let h = packet::header_len(&b, false).unwrap();
    let parts = fragment::split(&b, h, 600).unwrap();
    assert!(parts.len() >= 2, "未生成分片");
    for part in &parts[1..] {
        assert_eq!(part[0] & 15, 5, "非首片复制了不应复制的私有选项");
    }
    let mut r = Reassembler::default();
    let mut complete = None;
    for part in parts.iter().rev() {
        let ph = packet::header_len(part, false).unwrap();
        complete = r.add(part, ph, Instant::now()).unwrap();
    }
    assert_eq!(complete.unwrap(), b, "乱序分片重组结果不同");
    // 入站同样先重组再查找回程五元组。
    let reply = tcp(NAT_IP, CLIENT, 22, 40000, &[0x5a; 2500]);
    let parts = fragment::split(&reply, 20, 600).unwrap();
    let mut complete = None;
    for part in parts.into_iter().rev() {
        complete = e.incoming(part).unwrap();
    }
    assert_eq!(complete.unwrap(), tcp(TARGET, CLIENT, 22, 40000, &[0x5a; 2500]), "入站分片未正确还原");
}

#[test]
fn outgoing_fragment_reassembly() {
    let e = engine();
    let b = tcp(CLIENT, TARGET, 40000, 22, &[1; 2000]);
    let parts = fragment::split(&b, 20, 600).unwrap();
    let mut result = None;
    for (i, part) in parts.into_iter().rev().enumerate() {
        match e.outgoing(part).unwrap() {
            Verdict::Pending => assert!(i < 3),
            Verdict::Forward(b) => result = Some(b),
            Verdict::Reply(_) => panic!("unexpected reply"),
        }
    }
    assert_eq!(result.unwrap(), forward(engine().outgoing(b)), "出站分片转换不一致");
}

#[test]
fn fragment_overlap_expiry_and_ecn() {
    let b = tcp(NAT_IP, CLIENT, 22, 40000, &[1; 1000]);
    let parts = fragment::split(&b, 20, 600).unwrap();
    let mut r = Reassembler::default();
    let now = Instant::now();
    assert!(r.add(&parts[0], 20, now).unwrap().is_none());
    assert!(r.add(&parts[0], 20, now).unwrap().is_none(), "重复分片处理错误");
    let mut bad = parts[0].clone();
    *bad.last_mut().unwrap() += 1;
    assert!(r.add(&bad, 20, now).is_err(), "接受了冲突的重叠分片");
    assert_eq!(r.stored_bytes(), 0, "冲突分片没有释放内存");
    r.add(&parts[0], 20, now).unwrap();
    let last = parts.last().unwrap();
    r.add(last, 20, now + Duration::from_secs(60)).unwrap();
    assert!(r.assemblies() == 1 && r.stored_bytes() < b.len(), "过期分片未释放");
}

#[test]
fn icmp_quoted_tcp_and_mtu() {
    let e = engine();
    forward(e.outgoing(tcp(CLIENT, TARGET2, 40000, 22, b"")));
    let wire = forward(e.outgoing(tcp(CLIENT, TARGET, 40000, 22, b"payload")));
    let qh = packet::header_len(&wire, false).unwrap();
    for quoted_len in [qh + 8, wire.len()] {
        let mut b = BytesMut::zeroed(28 + quoted_len);
        b[0] = 0x45;
        b[8] = 64;
        b[9] = 1;
        packet::set_src(&mut b, NAT_IP);
        packet::set_dst(&mut b, CLIENT);
        let len = b.len() as u16;
        put16(&mut b, 2, len);
        b[20] = 3;
        b[21] = 4;
        put16(&mut b, 26, 1300);
        b[28..].copy_from_slice(&wire[..quoted_len]);
        fix_ip(&mut b, 20);
        packet::fix_transport(&mut b, 20, NAT_IP, CLIENT, false).unwrap();
        let out = e.incoming(b).unwrap().unwrap();
        assert_checksums(&out);
        assert_eq!(get16(&out, 26), 1292, "PMTU 没有扣除扩展开销");
        let quote = &out[28..];
        let h = packet::header_len(quote, true).unwrap();
        assert!(h == 20 && packet::dst(quote) == TARGET && get16(quote, 20) == 40000, "ICMP 引用报文未还原");
        if quoted_len == wire.len() {
            assert_checksums(quote);
        }
    }
}

#[test]
fn udp_zero_checksum_and_icmp_echo() {
    for proto in [17u8, 1] {
        let e = engine();
        let mut b = BytesMut::zeroed(32);
        b[0] = 0x45;
        b[8] = 64;
        b[9] = proto;
        packet::set_src(&mut b, CLIENT);
        packet::set_dst(&mut b, TARGET);
        put16(&mut b, 2, 32);
        if proto == 17 {
            put16(&mut b, 20, 40000);
            put16(&mut b, 22, 53);
            put16(&mut b, 24, 12);
        } else {
            b[20] = 8;
            put16(&mut b, 24, 1234);
        }
        b[28..].copy_from_slice(b"test");
        fix_ip(&mut b, 20);
        packet::fix_transport(&mut b, 20, CLIENT, TARGET, true).unwrap();
        let mut q = forward(e.outgoing(b));
        let h = packet::header_len(&q, false).unwrap();
        if proto == 17 {
            assert_eq!(get16(&q, h + 6), 0, "IPv4 UDP 零校验和被改变");
        }
        let h = strip_option(&mut q, h).unwrap();
        assert_eq!(h, 20);
        packet::set_src(&mut q, NAT_IP);
        packet::set_dst(&mut q, CLIENT);
        if proto == 17 {
            q[20..24].copy_from_slice(&[0, 53, 0x9c, 0x40]);
        } else {
            q[20] = 0;
        }
        fix_ip(&mut q, 20);
        packet::fix_transport(&mut q, 20, NAT_IP, CLIENT, true).unwrap();
        let reply = e.incoming(q).unwrap().unwrap();
        assert!(packet::src(&reply) == TARGET && &reply[28..] == b"test", "回包载荷或地址错误");
        assert_checksums(&reply);
    }
}

#[test]
fn header_checksum_and_ecn() {
    let mut b = decode(ORIGINAL_HEX);
    b[8] -= 1;
    assert_eq!(engine().outgoing(b).unwrap_err(), Error::Packet, "接受了损坏的 IP 头校验和");
    let mut b = tcp(NAT_IP, CLIENT, 22, 40000, &[1; 1000]);
    b[1] = 2; // ECT(0)
    fix_ip(&mut b, 20);
    let parts = fragment::split(&b, 20, 600).unwrap();
    let mut r = Reassembler::default();
    r.add(&parts[0], 20, Instant::now()).unwrap();
    // 带 CE 的重复首片不能丢失拥塞反馈。
    let mut ce = parts[0].clone();
    ce[1] = 3;
    fix_ip(&mut ce, 20);
    r.add(&ce, 20, Instant::now()).unwrap();
    let out = r.add(&parts[1], 20, Instant::now()).unwrap().expect("重组完成");
    assert_eq!(out[1] & 3, 3, "重组丢失了 ECN 标记");
}

#[test]
fn existing_options_and_parameter_problem() {
    let e = engine();
    let mut p = tcp(CLIENT, TARGET, 40000, 22, b"opaque");
    let ph = replace_options(&mut p, 20, &[0x94, 4, 0, 0, 1]).unwrap(); // Router Alert、NOP、填充
    let wire = forward(e.outgoing(p.clone()));
    let qh = packet::header_len(&wire, false).unwrap();
    assert!(qh == ph + OPTION_SIZE && wire[qh..] == p[ph..], "已有 IP 选项或传输层载荷被破坏");
    let mut stripped = wire.clone();
    let sh = strip_option(&mut stripped, qh).unwrap();
    assert_eq!(stripped[20..sh], p[20..ph], "已有 IP 选项未保留");
    // 参数问题的指针必须仍指向线路上被拒绝的那个选项。
    let mut b = BytesMut::zeroed(28 + qh + 8);
    b[0] = 0x45;
    b[8] = 64;
    b[9] = 1;
    packet::set_src(&mut b, NAT_IP);
    packet::set_dst(&mut b, CLIENT);
    let len = b.len() as u16;
    put16(&mut b, 2, len);
    b[20] = 12;
    b[24] = 25;
    b[28..].copy_from_slice(&wire[..qh + 8]);
    fix_ip(&mut b, 20);
    packet::fix_transport(&mut b, 20, NAT_IP, CLIENT, false).unwrap();
    let out = e.incoming(b).unwrap().unwrap();
    assert_checksums(&out);
    let quote = &out[28..];
    packet::header_len(quote, true).unwrap();
    assert!(out[24] == 25 && quote[25] == OPTION_TYPE && packet::dst(quote) == TARGET, "Parameter Problem 的指针或引用目标被改变");
}

#[test]
fn adapter_mtu_feedback_and_continuation() {
    let a = Adapter::new(engine(), 1300);
    let mut b = tcp(CLIENT, TARGET, 40000, 22, &[1; 1260]);
    put16(&mut b, 6, 0x4000);
    fix_ip(&mut b, 20);
    let mut out = Vec::new();
    a.egress(b, &mut out);
    let [Egress::Local(icmp)] = &out[..] else { panic!("没有向网络栈反馈 MTU: {out:?}") };
    assert_eq!(get16(icmp, 26), 1292, "没有向网络栈反馈正确 MTU");
    assert_checksums(icmp);
    out.clear();
    a.egress(decode(ORIGINAL_HEX), &mut out);
    let [Egress::Wire(w)] = &out[..] else { panic!("丢包后的继续处理错误") };
    assert_eq!(*w, decode(WIRE_HEX));
}

#[test]
fn adapter_fragments_large_non_df_packets() {
    let a = Adapter::new(engine(), 600);
    let mut out = Vec::new();
    a.egress(tcp(CLIENT, TARGET, 40000, 22, &[7; 1500]), &mut out);
    assert!(out.len() >= 3);
    let mut r = Reassembler::default();
    let mut complete = None;
    for o in &out {
        let Egress::Wire(f) = o else { panic!("unexpected local packet") };
        assert!(f.len() <= 600);
        let h = packet::header_len(f, false).unwrap();
        complete = r.add(f, h, Instant::now()).unwrap();
    }
    let complete = complete.unwrap();
    assert_eq!(packet::dst(&complete), NAT_IP);
    assert_eq!(complete.len(), 40 + 1500 + OPTION_SIZE);
}

#[test]
fn concurrent_flows_and_expiry() {
    let e = std::sync::Arc::new(engine());
    let threads: Vec<_> = (0..32u16)
        .map(|i| {
            let e = e.clone();
            std::thread::spawn(move || {
                forward(e.outgoing(tcp(CLIENT, TARGET, 40000 + i, 22, b"")));
                e.incoming(tcp(NAT_IP, CLIENT, 22, 40000 + i, b"")).unwrap();
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(e.stats().sessions, 32);
    let later = Instant::now() + Duration::from_secs(3 * 3600);
    let b = tcp(NAT_IP, CLIENT, 22, 40000, b"");
    assert_eq!(e.incoming_at(b.clone(), later).unwrap().unwrap(), b);
    assert!(e.state.lock().unwrap().table.is_empty(), "会话过期未清理");
}

// ---- 会话生命周期（lifecycle_test.go）----

fn out_at(e: &Engine, b: BytesMut, now: Instant) -> Verdict {
    e.outgoing_at(b, now).unwrap()
}

fn restored_src(e: &Engine, b: BytesMut, now: Instant) -> Ipv4Addr {
    packet::src(&e.incoming_at(b, now).unwrap().unwrap())
}

#[test]
fn closed_tcp_flows_do_not_exhaust_session_table() {
    for reset in [false, true] {
        let e = engine();
        let now = Instant::now();
        for i in 0..MAX_SESSIONS {
            let port = (i as u16).wrapping_add(1024);
            forward(Ok(out_at(&e, tcp_flags(CLIENT, TARGET, port, 443, b"", SYN), now)));
            e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, port, b"", SYN_ACK), now).unwrap();
            if reset {
                e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, port, b"", RST), now).unwrap();
            } else {
                out_at(&e, tcp_flags(CLIENT, TARGET, port, 443, b"", FIN_ACK), now);
                e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, port, b"", FIN_ACK), now).unwrap();
            }
        }
        let later = now + Duration::from_secs(5 * 60);
        assert!(matches!(out_at(&e, tcp_flags(CLIENT, TARGET2, 1000, 443, b"", SYN), later), Verdict::Forward(_)), "closed flows still consume capacity");
    }
}

#[test]
fn half_closed_tcp_remains_usable() {
    let e = engine();
    let now = Instant::now();
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", SYN), now);
    e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, 40000, b"", SYN_ACK), now).unwrap();
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", FIN_ACK), now);
    let later = now + Duration::from_secs(5 * 60);
    assert_eq!(restored_src(&e, tcp(NAT_IP, CLIENT, 443, 40000, b"response after request EOF"), later), TARGET, "half-closed response lost");
}

#[test]
fn new_syn_resets_closing_expiry() {
    let e = engine();
    let mut now = Instant::now();
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", SYN), now);
    e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, 40000, b"", RST), now).unwrap();
    now += Duration::from_secs(60);
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", SYN), now);
    e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, 40000, b"", SYN_ACK), now).unwrap();
    now += Duration::from_secs(5 * 60);
    assert_eq!(restored_src(&e, tcp(NAT_IP, CLIENT, 443, 40000, b"new connection"), now), TARGET, "new connection inherited closed expiry");
}

#[test]
fn syn_only_sessions_use_transitory_timeout() {
    // 对端始终不回 SYN-ACK（例如 CONNECT 重试）：会话按 RFC 5382 的 4 分钟过期，
    // 而不是已建立连接的 2 小时 4 分钟。
    let e = engine();
    let now = Instant::now();
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", SYN), now);
    let before = now + Duration::from_secs(4 * 60 - 1);
    assert_eq!(restored_src(&e, tcp_flags(NAT_IP, CLIENT, 443, 40000, b"", SYN_ACK), before), TARGET);
    let e = engine();
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", SYN), now);
    let after = now + Duration::from_secs(4 * 60 + 1);
    assert_eq!(restored_src(&e, tcp_flags(NAT_IP, CLIENT, 443, 40000, b"", SYN_ACK), after), NAT_IP, "SYN-only session kept past 4 minutes");
}

#[test]
fn established_sessions_survive_two_hours_idle() {
    let e = engine();
    let now = Instant::now();
    out_at(&e, tcp_flags(CLIENT, TARGET, 40000, 443, b"", SYN), now);
    e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, 40000, b"", SYN_ACK), now).unwrap();
    let later = now + Duration::from_secs(2 * 3600);
    assert_eq!(restored_src(&e, tcp(NAT_IP, CLIENT, 443, 40000, b"late"), later), TARGET);
}

#[test]
fn full_table_evicts_closed_sessions_immediately() {
    let e = engine();
    let now = Instant::now();
    for i in 0..MAX_SESSIONS {
        let port = (i as u16).wrapping_add(1024);
        out_at(&e, tcp_flags(CLIENT, TARGET, port, 443, b"", SYN), now);
        e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, port, b"", RST), now).unwrap();
    }
    // 已关闭会话尚未到期，但表满时应被淘汰，新连接不受影响。
    let soon = now + Duration::from_secs(30);
    assert!(matches!(out_at(&e, tcp_flags(CLIENT, TARGET2, 1000, 443, b"", SYN), soon), Verdict::Forward(_)));
    let stats = e.stats();
    assert!(stats.evicted > 0 && stats.sessions <= MAX_SESSIONS && stats.refused == 0, "{stats:?}");
}

fn small_engine(capacity: usize) -> Engine {
    Engine::with_capacity(Some(CLIENT), &config(), capacity).unwrap()
}

fn establish(e: &Engine, port: u16, now: Instant) {
    forward(Ok(out_at(e, tcp_flags(CLIENT, TARGET, port, 443, b"", SYN), now)));
    e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, port, b"", SYN_ACK), now).unwrap();
}

#[test]
fn unestablished_sessions_are_evicted_before_established_ones() {
    let e = small_engine(4);
    let now = Instant::now();
    establish(&e, 1, now);
    establish(&e, 2, now);
    out_at(&e, tcp_flags(CLIENT, TARGET, 3, 443, b"", SYN), now);
    out_at(&e, tcp_flags(CLIENT, TARGET, 4, 443, b"", SYN), now);
    assert!(matches!(out_at(&e, tcp_flags(CLIENT, TARGET, 5, 443, b"", SYN), now), Verdict::Forward(_)));
    for port in [1, 2, 5] {
        assert_eq!(restored_src(&e, tcp(NAT_IP, CLIENT, 443, port, b""), now), TARGET, "port {port}");
    }
    assert_eq!(restored_src(&e, tcp(NAT_IP, CLIENT, 443, 3, b""), now), NAT_IP, "未建立会话没有被优先淘汰");
}

#[test]
fn full_table_of_active_flows_refuses_with_reset() {
    let e = small_engine(2);
    let now = Instant::now();
    establish(&e, 1, now);
    establish(&e, 2, now);
    let mut syn = tcp_flags(CLIENT, TARGET, 3, 443, b"", SYN);
    put16(&mut syn, 24, 0x1234);
    put16(&mut syn, 26, 0x5678);
    fix_ip(&mut syn, 20);
    packet::fix_transport(&mut syn, 20, CLIENT, TARGET, false).unwrap();
    let Verdict::Reply(rst) = out_at(&e, syn, now) else { panic!("满表时没有拒绝") };
    assert_checksums(&rst);
    assert_eq!((packet::src(&rst), packet::dst(&rst)), (TARGET, CLIENT));
    assert_eq!((get16(&rst, 20), get16(&rst, 22)), (443, 3));
    // RST|ACK，确认号 = SYN 序号 + 1。
    assert_eq!(rst[33], 0x14);
    assert_eq!(u32::from_be_bytes([rst[28], rst[29], rst[30], rst[31]]), 0x1234_5679);
    // 不对 RST 回 RST，也不对非 TCP 报文伪造回包。
    assert_eq!(e.outgoing_at(tcp_flags(CLIENT, TARGET, 4, 443, b"", RST), now).unwrap_err(), Error::Full);
    let stats = e.stats();
    assert_eq!((stats.refused, stats.reset_sent, stats.sessions), (2, 1, 2));
    // 连接关闭后可再次接纳新连接。
    e.incoming_at(tcp_flags(NAT_IP, CLIENT, 443, 1, b"", RST), now).unwrap();
    let later = now + Duration::from_millis(200);
    assert!(matches!(out_at(&e, tcp_flags(CLIENT, TARGET, 5, 443, b"", SYN), later), Verdict::Forward(_)));
}

/// 与 Go 版 FuzzPackets 等价的确定性模糊测试：任意输入都不能 panic。
#[test]
fn arbitrary_packets_never_panic() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let e = engine();
    let a = Adapter::new(engine(), 576);
    let seeds = [decode(ORIGINAL_HEX), decode(WIRE_HEX), tcp(NAT_IP, CLIENT, 22, 40000, &[0; 64]), BytesMut::from(&[0x45u8][..])];
    for i in 0..50_000 {
        let mut b = if i % 3 == 0 {
            let n = (next() % 200) as usize;
            BytesMut::from(&(0..n).map(|_| next() as u8).collect::<Vec<_>>()[..])
        } else {
            seeds[i % seeds.len()].clone()
        };
        for _ in 0..(next() % 4) {
            if !b.is_empty() {
                let at = (next() as usize) % b.len();
                b[at] ^= 1 << (next() % 8);
            }
        }
        // 多数随机报文头部校验和不对；按一定比例修正，覆盖更深的路径。
        if b.len() >= 20 && next() % 2 == 0 {
            let h = usize::from(b[0] & 15) * 4;
            if (20..=b.len()).contains(&h) {
                fix_ip(&mut b, h);
            }
        }
        let _ = e.outgoing(b.clone());
        let _ = e.incoming(b.clone());
        let mut out = Vec::new();
        a.egress(b.clone(), &mut out);
        let _ = a.ingress(b);
    }
}
