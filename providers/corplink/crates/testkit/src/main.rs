//! 集成测试的网关侧工具（不进入运行镜像）。
//!
//! - `serve <addr>`：TCP 测试服务。连接的第一个字节选择模式：
//!   `e` 回显到 EOF；`s` 读到 EOF 后回送长度（8 字节大端）与 SHA-256；
//!   `g` 读取 8 字节长度后发送该长度的确定性数据；`h` 接受后不再读取（模拟慢接收端）。
//! - `bridge <tcp-listen> <udp-target>`：把飞连 TCP 外层（4 字节小端长度分帧）转为 UDP，
//!   让内核 WireGuard 充当 TCP 网关。

use std::env;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use feilian_centralnat::packet;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// 生成数据的确定性模式，客户端据此校验。
pub fn pattern(offset: u64) -> u8 {
    (offset.wrapping_mul(2654435761) >> 13) as u8
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("serve") => serve(args[2].parse().expect("listen address")).await,
        Some("bridge") => bridge(args[2].parse().expect("tcp address"), args[3].parse().expect("udp address")).await,
        Some("dns") => {
            dns(
                args[2].parse().expect("dns listen address"),
                &args[3],
                args[4].parse().expect("A record"),
                args.get(5).map(|a| a.parse().expect("AAAA record")),
            )
            .await
        }
        Some("mock-api") => {
            mock_api(
                args[2].parse().expect("api listen address"),
                args[3].parse().expect("gateway ip"),
                args[4].parse().expect("vpn port"),
                args[5].clone(),
            )
            .await
        }
        Some("http-get") => {
            http_get(args[2].parse().expect("http address"), &args[3], &args[4]).await
        }
        Some("socks-check") => {
            socks_check(
                args[2].parse().expect("socks proxy address"),
                args[3].parse().expect("target address"),
                args[4].as_bytes()[0],
            )
            .await
        }
        Some("central") => central(
            &args[2],
            args[3].parse().expect("NatIP"),
            args[4].parse().expect("client address"),
            args[5].parse().expect("service address"),
        ),
        _ => {
            eprintln!(
                "用法：feilian-testkit serve|bridge|dns|mock-api|http-get|socks-check ..."
            );
            std::process::exit(2);
        }
    }
}

async fn serve(addr: SocketAddr) -> std::io::Result<()> {
    let l = TcpListener::bind(addr).await?;
    eprintln!("testkit serve {addr}");
    loop {
        let (s, _) = l.accept().await?;
        tokio::spawn(async move {
            let _ = handle(s).await;
        });
    }
}

async fn handle(mut s: TcpStream) -> std::io::Result<()> {
    let mut mode = [0u8; 1];
    s.read_exact(&mut mode).await?;
    match mode[0] {
        b'e' => {
            let (mut r, mut w) = s.split();
            tokio::io::copy(&mut r, &mut w).await?;
            w.shutdown().await
        }
        b's' => {
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 256 << 10];
            let mut total = 0u64;
            loop {
                let n = s.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            s.write_all(&total.to_be_bytes()).await?;
            s.write_all(&hasher.finalize()).await?;
            s.shutdown().await
        }
        b'g' => {
            let mut len = [0u8; 8];
            s.read_exact(&mut len).await?;
            let total = u64::from_be_bytes(len);
            let mut buf = vec![0u8; 256 << 10];
            let mut sent = 0u64;
            while sent < total {
                let n = (total - sent).min(buf.len() as u64) as usize;
                for (i, b) in buf[..n].iter_mut().enumerate() {
                    *b = pattern(sent + i as u64);
                }
                s.write_all(&buf[..n]).await?;
                sent += n as u64;
            }
            s.shutdown().await
        }
        b'G' => {
            // HTTP GET（feilian-cli --check 的公司地址探测）：读完请求头后回应 200。
            let mut head = b"G".to_vec();
            let mut chunk = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 << 10 {
                let n = s.read(&mut chunk).await?;
                if n == 0 {
                    return Ok(());
                }
                head.extend_from_slice(&chunk[..n]);
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await?;
            s.shutdown().await
        }
        b'h' => {
            // 保持连接但不读取，直到对端关闭（读到 EOF 前不会返回，因为从不读取）。
            std::future::pending::<()>().await;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// 最小 DNS 服务：只回答指定的 A/AAAA，其他名字返回 NXDOMAIN。
/// 用于验证客户端把域名查询发进隧道、并从隧道 DNS 取得结果。
async fn dns(listen: SocketAddr, name: &str, a: Ipv4Addr, aaaa: Option<Ipv6Addr>) -> std::io::Result<()> {
    let sock = UdpSocket::bind(listen).await?;
    eprintln!("testkit dns {listen} {name} A={a} AAAA={}", aaaa.map_or_else(|| "-".into(), |v| v.to_string()));
    let mut buf = [0u8; 1500];
    loop {
        let (n, from) = sock.recv_from(&mut buf).await?;
        if let Some(reply) = dns_response(&buf[..n], name, a, aaaa) {
            sock.send_to(&reply, from).await?;
        }
    }
}

fn dns_response(query: &[u8], name: &str, a: Ipv4Addr, aaaa: Option<Ipv6Addr>) -> Option<Vec<u8>> {
    if query.len() < 12 || u16::from_be_bytes([query[4], query[5]]) != 1 {
        return None;
    }
    let mut at = 12;
    let mut labels = Vec::new();
    loop {
        let len = *query.get(at)?;
        at += 1;
        if len == 0 {
            break;
        }
        if len & 0xc0 != 0 {
            return None;
        }
        let len = usize::from(len);
        labels.push(std::str::from_utf8(query.get(at..at + len)?).ok()?.to_ascii_lowercase());
        at += len;
    }
    let question = query.get(12..at + 4)?;
    let qtype = u16::from_be_bytes([query[at], query[at + 1]]);
    let matches = labels.join(".") == name.to_ascii_lowercase();
    let answer_len = match (matches, qtype) {
        (true, 1) => 4,
        (true, 28) if aaaa.is_some() => 16,
        _ => 0,
    };
    let mut out = Vec::with_capacity(12 + question.len() + 16 + answer_len);
    out.extend_from_slice(&query[..2]);
    let flags: u16 = if matches { 0x8180 } else { 0x8183 };
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&u16::from(answer_len != 0).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(question);
    if answer_len != 0 {
        out.extend_from_slice(&[0xc0, 0x0c]);
        out.extend_from_slice(&qtype.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&60u32.to_be_bytes());
        out.extend_from_slice(&(answer_len as u16).to_be_bytes());
        match (qtype, aaaa) {
            (1, _) => out.extend_from_slice(&a.octets()),
            (28, Some(v6)) => out.extend_from_slice(&v6.octets()),
            _ => unreachable!(),
        }
    }
    Some(out)
}

/// 进程级恢复测试用的模拟控制面：只实现运行所需的最小接口，不校验签名。
/// v1 账号密码登录只接受 `it@example.com` / `it-password`。
async fn mock_api(
    listen: SocketAddr,
    node: IpAddr,
    vpn_port: u16,
    gateway_pub: String,
) -> std::io::Result<()> {
    let l = TcpListener::bind(listen).await?;
    let api_port = l.local_addr()?.port();
    eprintln!("testkit mock-api {listen} node={node} api_port={api_port} vpn_port={vpn_port}");
    loop {
        let (mut s, _) = l.accept().await?;
        let gateway_pub = gateway_pub.clone();
        tokio::spawn(async move {
            let _ = handle_mock(&mut s, node, api_port, vpn_port, &gateway_pub).await;
        });
    }
}

async fn handle_mock(
    s: &mut TcpStream,
    node: IpAddr,
    api_port: u16,
    vpn_port: u16,
    gateway_pub: &str,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > 64 << 10 {
            return Ok(());
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.lines();
    let path = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_string();
    let len: usize = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);
    while buf.len() < end + 4 + len {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    eprintln!("mock-api {path}");
    let request: serde_json::Value = serde_json::from_slice(&buf[end + 4..]).unwrap_or_default();
    let (status, body, cookies): (u16, serde_json::Value, Vec<&str>) = match path.as_str() {
        "/api/login/setting" => (
            200,
            json!({"code": 0, "data": {"login_version": "v1", "login_orders": ["feilian", "lark"],
                "login_account": ["email", "mobile"], "password_encrypted": true}}),
            vec![],
        ),
        // 密文为 it-password 按 v1 规则加密的结果（宿主机 openssl enc 计算）。
        "/api/v1/login"
            if request
                == json!({"login_scene": "feilian", "account_type": "email", "account": "it@example.com",
                    "password": "b193faf5723ee2ccaa608f653690d45a"}) =>
        {
            let _ = std::fs::remove_file("/tmp/feilian-session-expired");
            (200, json!({"code": 0, "data": {"result": "success", "next": {"action": "GoToLink"}}}),
             vec!["session=it.session; Path=/; Max-Age=3600"])
        }
        "/api/v1/login" => (200, json!({"code": 10110001, "message": "用户名或密码错误"}), vec![]),
        "/api/v2/p/otp" => (200, json!({"code": 0, "data": {"url": ""}}), vec![]),
        "/api/tpslogin/link" => (
            200,
            json!({"code": 0, "data": [
                {"alias": "lark", "login_url": "https://example.com/auth", "token": "it"}]}),
            vec![],
        ),
        "/api/tpslogin/token/check" => (
            200,
            json!({"code": 0, "data": {
                "url": "otpauth://totp/it?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"}}),
            vec![],
        ),
        "/api/vpn/list" if std::path::Path::new("/tmp/feilian-session-expired").exists() =>
            (200, json!({"code": 101}), vec![]),
        "/api/vpn/list" => (
            200,
            json!({"code": 0, "data": [
                {"ip": node.to_string(), "api_port": api_port, "vpn_port": vpn_port,
                 "protocol_mode": 2, "en_name": "IT"}]}),
            vec![],
        ),
        "/vpn/ping" => (
            200,
            json!({"code": 0}),
            vec![
                "vpn-token=it.jwt.token; Path=/; Max-Age=3600",
                "csrf-token=it.csrf; Path=/; Max-Age=3600",
            ],
        ),
        "/vpn/conn" => (
            200,
            json!({"code": 0, "data": {
                "ip": "100.64.0.2", "ipv6": "", "ip_mask": "19",
                "public_key": gateway_pub,
                "setting": {
                    "vpn_mtu": 1420, "vpn_dns": "10.99.0.1",
                    "vpn_route_full": ["10.99.0.0/24"],
                    "vpn_route_split": ["10.99.0.0/24"],
                    "ip_nats": []
                }}}),
            vec![],
        ),
        "/vpn/report" => (200, json!({"code": 0, "data": {}}), vec![]),
        _ => (404, json!({"code": 404, "data": {}}), vec![]),
    };
    let body = body.to_string();
    let cookies: String = cookies.iter().map(|c| format!("Set-Cookie: {c}\r\n")).collect();
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nDate: Tue, 27 Oct 2026 03:00:00 GMT\r\n\
         {cookies}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(response.as_bytes()).await?;
    s.shutdown().await
}

async fn http_get(addr: SocketAddr, host: &str, path: &str) -> std::io::Result<()> {
    let mut s = TcpStream::connect(addr).await?;
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await?;
    let mut response = Vec::new();
    s.read_to_end(&mut response).await?;
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::other("HTTP 响应不完整"))?;
    let status = head.lines().next().unwrap_or_default();
    if !status.starts_with("HTTP/1.1 200") {
        return Err(std::io::Error::other(format!("HTTP 状态异常: {status}")));
    }
    print!("{body}");
    Ok(())
}

async fn socks_check(
    proxy: SocketAddr,
    target: SocketAddr,
    mode: u8,
) -> std::io::Result<()> {
    let mut s = TcpStream::connect(proxy).await?;
    s.write_all(&[5, 1, 0]).await?;
    let mut reply = [0u8; 2];
    s.read_exact(&mut reply).await?;
    if reply != [5, 0] {
        return Err(std::io::Error::other(format!("SOCKS 方法协商失败: {reply:?}")));
    }
    let IpAddr::V4(ip) = target.ip() else {
        return Err(std::io::Error::other("仅支持 IPv4 目标"));
    };
    let mut req = vec![5, 1, 0, 1];
    req.extend_from_slice(&ip.octets());
    req.extend_from_slice(&target.port().to_be_bytes());
    s.write_all(&req).await?;
    let mut reply = [0u8; 10];
    s.read_exact(&mut reply).await?;
    if reply[1] != 0 {
        return Err(std::io::Error::other(format!("SOCKS 建连失败: {}", reply[1])));
    }
    s.write_all(&[mode]).await?;
    let payload = b"feilian-process-recovery";
    s.write_all(payload).await?;
    let mut got = vec![0u8; payload.len()];
    tokio::time::timeout(Duration::from_secs(10), s.read_exact(&mut got))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "SOCKS 数据超时"))??;
    if got != payload {
        return Err(std::io::Error::other("SOCKS 数据不一致"));
    }
    eprintln!("socks-check ok via {proxy} to {target}");
    Ok(())
}

/// Central 网关侧：从 nat0 读报文，完成与客户端互逆的地址/选项改写后写回 TUN。
/// 独立于客户端实现，用作端到端验证的对端。
fn central(
    tun_name: &str,
    nat: Ipv4Addr,
    client: Ipv4Addr,
    service: Ipv4Addr,
) -> std::io::Result<()> {
    let mut config = tun::Configuration::default();
    config.tun_name(tun_name).mtu(1500).up();
    let mut device = tun::create(&config)?;
    let route = format!("{nat}/32");
    let status = std::process::Command::new("ip")
        .args(["route", "replace", &route, "dev", tun_name])
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("添加 NatIP 路由失败"));
    }
    eprintln!("testkit central {tun_name} NatIP={nat} client={client} service={service}");
    let mut buf = vec![0u8; 65535];
    loop {
        let n = device.read(&mut buf)?;
        let out = match central_translate(&buf[..n], nat, client, service) {
            Ok(Some(out)) => out,
            Ok(None) => continue,
            Err(e) => {
                eprintln!(
                    "central: 丢弃报文（{e}）：长度 {n}，前 48 字节 {:02x?}",
                    &buf[..n.min(48)]
                );
                continue;
            }
        };
        device.write_all(&out)?;
    }
}

fn central_option_target(b: &[u8], h: usize) -> Result<Ipv4Addr, String> {
    let mut i = 20;
    while i < h {
        match b[i] {
            0 => break,
            1 => i += 1,
            kind => {
                let len = usize::from(*b.get(i + 1).ok_or("选项截断")?);
                if len < 2 || i + len > h {
                    return Err("选项长度无效".into());
                }
                if kind == 0x7f {
                    if len != 8 {
                        return Err("Central 选项长度不是 8".into());
                    }
                    return Ok(Ipv4Addr::new(b[i + 2], b[i + 3], b[i + 4], b[i + 5]));
                }
                i += len;
            }
        }
    }
    Err("缺少 Central 目标选项".into())
}

/// `None` 表示不是发往 NatIP 的报文，原样忽略。
fn central_translate(
    b: &[u8],
    nat: Ipv4Addr,
    client: Ipv4Addr,
    service: Ipv4Addr,
) -> Result<Option<Vec<u8>>, String> {
    // 只处理 IPv4；nat0 上还会有内核的 IPv6 邻居发现报文，直接忽略。
    if b.is_empty() || b[0] >> 4 != 4 {
        return Ok(None);
    }
    let h = packet::header_len(b, false).map_err(|_| "无效 IPv4 头")?;
    let total = packet::total_len(b);
    if total > b.len() || packet::dst(b) != nat {
        return Ok(None);
    }
    let payload = &b[h..total];
    if packet::src(b) == client {
        // 客户端 → NatIP：去掉 0x7f 选项，源改为 NatIP、目标改为逻辑目标。
        let target = central_option_target(b, h)?;
        let mut out = Vec::with_capacity(20 + payload.len());
        out.extend_from_slice(&b[..20]);
        out[0] = 0x45;
        packet::put16(&mut out, 2, (20 + payload.len()) as u16);
        packet::set_src(&mut out, nat);
        packet::set_dst(&mut out, target);
        out.extend_from_slice(payload);
        packet::fix_ip(&mut out, 20);
        packet::fix_transport(&mut out, 20, nat, target, true)
            .map_err(|_| "传输层校验失败")?;
        Ok(Some(out))
    } else {
        // 服务端 → NatIP：源改为 NatIP、目标改为客户端，并加 0x7e 选项。
        let mut out = Vec::with_capacity(28 + payload.len());
        out.extend_from_slice(&b[..20]);
        out[0] = 0x47;
        packet::put16(&mut out, 2, (28 + payload.len()) as u16);
        packet::set_src(&mut out, nat);
        packet::set_dst(&mut out, client);
        out.resize(28, 0);
        let o = service.octets();
        out[20..28].copy_from_slice(&[0x7e, 8, o[0], o[1], o[2], o[3], 0, 0]);
        out.extend_from_slice(payload);
        packet::fix_ip(&mut out, 28);
        // 客户端还原后会按原始目标重算传输层校验和。
        Ok(Some(out))
    }
}

async fn bridge(tcp: SocketAddr, udp: SocketAddr) -> std::io::Result<()> {
    let l = TcpListener::bind(tcp).await?;
    eprintln!("testkit bridge {tcp} -> {udp}");
    loop {
        let (s, _) = l.accept().await?;
        tokio::spawn(async move {
            let _ = relay(s, udp).await;
        });
    }
}

async fn relay(s: TcpStream, target: SocketAddr) -> std::io::Result<()> {
    let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    sock.connect(target).await?;
    let (mut r, mut w) = s.into_split();
    let up = {
        let sock = sock.clone();
        async move {
            let mut buf = vec![0u8; 65535];
            loop {
                let mut len = [0u8; 4];
                r.read_exact(&mut len).await?;
                let n = u32::from_le_bytes(len) as usize;
                if n > buf.len() {
                    return Err(std::io::Error::other("帧过长"));
                }
                r.read_exact(&mut buf[..n]).await?;
                sock.send(&buf[..n]).await?;
            }
            #[allow(unreachable_code)]
            Ok::<(), std::io::Error>(())
        }
    };
    let down = async move {
        let mut buf = vec![0u8; 65539];
        loop {
            let n = sock.recv(&mut buf[4..]).await?;
            buf[..4].copy_from_slice(&(n as u32).to_le_bytes());
            w.write_all(&buf[..4 + n]).await?;
        }
        #[allow(unreachable_code)]
        Ok::<(), std::io::Error>(())
    };
    tokio::select! {
        r = up => r,
        r = down => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(name: &str, qtype: u16) -> Vec<u8> {
        let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&1u16.to_be_bytes());
        q
    }

    fn tcp_packet(
        src: Ipv4Addr,
        dst: Ipv4Addr,
        sport: u16,
        dport: u16,
        option: Option<([u8; 8], Ipv4Addr)>,
    ) -> Vec<u8> {
        let h = if option.is_some() { 28 } else { 20 };
        let payload = b"x";
        let total = h + 20 + payload.len();
        let mut b = vec![0u8; total];
        b[0] = 0x40 | (h / 4) as u8;
        packet::put16(&mut b, 2, total as u16);
        b[8] = 64;
        b[9] = 6;
        packet::set_src(&mut b, src);
        packet::set_dst(&mut b, dst);
        if let Some((option, _)) = option {
            b[20..28].copy_from_slice(&option);
        }
        packet::put16(&mut b, h, sport);
        packet::put16(&mut b, h + 2, dport);
        b[h + 12] = 0x50;
        b[h + 13] = 0x02;
        packet::put16(&mut b, h + 14, 65535);
        b[h + 20..].copy_from_slice(payload);
        packet::fix_ip(&mut b, h);
        let pseudo = option.map_or(dst, |(_, target)| target);
        packet::fix_transport(&mut b, h, src, pseudo, true).unwrap();
        b
    }

    #[test]
    fn central_translation_is_inverse_in_both_directions() {
        let nat: Ipv4Addr = "169.254.42.1".parse().unwrap();
        let client: Ipv4Addr = "100.64.0.2".parse().unwrap();
        let service: Ipv4Addr = "10.99.0.1".parse().unwrap();
        let o = service.octets();
        let outbound = tcp_packet(
            client,
            nat,
            40000,
            7000,
            Some(([0x7f, 8, o[0], o[1], o[2], o[3], 0, 0], service)),
        );
        let wire = central_translate(&outbound, nat, client, service).unwrap().unwrap();
        assert_eq!((packet::src(&wire), packet::dst(&wire)), (nat, service));
        assert_eq!(wire[0] & 0x0f, 5, "选项应已去掉");
        assert!(packet::header_len(&wire, false).is_ok());
        let mut expected = wire.clone();
        packet::fix_transport(&mut expected, 20, nat, service, true).unwrap();
        assert_eq!(packet::get16(&wire, 20 + 16), packet::get16(&expected, 20 + 16));

        let reply = tcp_packet(service, nat, 7000, 40000, None);
        let restored = central_translate(&reply, nat, client, service).unwrap().unwrap();
        assert_eq!((packet::src(&restored), packet::dst(&restored)), (nat, client));
        assert_eq!(restored[0] & 0x0f, 7);
        assert_eq!(&restored[20..22], &[0x7e, 8]);
        assert!(packet::header_len(&restored, false).is_ok());
        assert_eq!(packet::total_len(&restored), reply.len() + 8);

        let unrelated = tcp_packet(client, "10.99.0.1".parse().unwrap(), 1, 2, None);
        assert!(central_translate(&unrelated, nat, client, service).unwrap().is_none());
    }

    #[test]
    fn answers_the_configured_records_and_rejects_other_names() {
        let a: Ipv4Addr = "10.99.0.1".parse().unwrap();
        let aaaa: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let reply = dns_response(&query("svc.test", 1), "svc.test", a, Some(aaaa)).unwrap();
        assert_eq!(&reply[..2], &[0x12, 0x34]);
        assert_eq!(u16::from_be_bytes([reply[6], reply[7]]), 1);
        assert_eq!(&reply[reply.len() - 4..], &a.octets());
        let reply = dns_response(&query("SVC.TEST", 28), "svc.test", a, Some(aaaa)).unwrap();
        assert_eq!(&reply[reply.len() - 16..], &aaaa.octets());
        let reply = dns_response(&query("other.test", 1), "svc.test", a, Some(aaaa)).unwrap();
        assert_eq!(u16::from_be_bytes([reply[2], reply[3]]) & 0x000f, 3, "应为 NXDOMAIN");
        assert_eq!(u16::from_be_bytes([reply[6], reply[7]]), 0);
    }
}
