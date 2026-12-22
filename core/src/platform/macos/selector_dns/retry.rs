use super::super::{ipv6, macos::output};
use anyhow::{Context, Result, ensure};
use std::{
    io::ErrorKind,
    net::{IpAddr, UdpSocket},
    os::fd::AsRawFd,
    process::Command,
    time::Duration,
};

// 只解析内核发起的单问题查询。域名长度、类型和类别都在发送前检查。
fn question(query: &[u8]) -> Result<(String, usize)> {
    ensure!(
        query.len() >= 12 && query[2] & 0xf8 == 0 && query[4..10] == [0, 1, 0, 0, 0, 0],
        "需要单个 DNS 查询"
    );
    let mut offset = 12;
    let mut labels = Vec::new();
    loop {
        let n = usize::from(*query.get(offset).context("缺少域名")?);
        offset += 1;
        if n == 0 {
            break;
        }
        ensure!(n <= 63 && offset + n < 12 + 255, "无效的 DNS 标签");
        let label = query.get(offset..offset + n).context("DNS 域名不完整")?;
        ensure!(
            label
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(b)),
            "无效的 DNS 域名"
        );
        labels.push(std::str::from_utf8(label)?);
        offset += n;
    }
    ensure!(
        labels.len() > 1 && matches!(query.get(offset..offset + 4), Some([0, 1 | 28, 0, 1])),
        "需要公网地址查询"
    );
    Ok((labels.join(".").to_ascii_lowercase(), offset + 4))
}

fn servers(config: &str, interface: &str, host: &str) -> Result<Vec<IpAddr>> {
    // 用户可能给公网后缀配置了企业专用解析，包括 /etc/resolver 和其他 VPN。
    for line in config.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() == "domain" || key.trim().starts_with("search domain[") {
            let suffix = value.trim().trim_end_matches('.').to_ascii_lowercase();
            ensure!(
                host != suffix && !host.ends_with(&format!(".{suffix}")),
                "域名由当前网络专用解析"
            );
        }
    }
    let (_, scoped) = config
        .split_once("DNS configuration (for scoped queries)")
        .context("无网卡 DNS 配置")?;
    let resolver = scoped
        .split("resolver #")
        .skip(1)
        .find(|block| {
            block.lines().any(|line| {
                line.split_once(':').is_some_and(|(key, value)| {
                    key.trim() == "if_index" && value.trim() == interface
                })
            })
        })
        .context("没有当前出口的 DNS 配置")?;
    let mut servers = Vec::new();
    for (key, value) in resolver.lines().filter_map(|line| line.split_once(':')) {
        if key.trim().starts_with("nameserver[") {
            let ip: IpAddr = value.trim().parse()?;
            ensure!(
                !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && value.trim() != "172.30.254.2",
                "无法通过物理网卡核实本机 DNS"
            );
            servers.push(ip);
        }
        ensure!(
            !matches!(key.trim(), "domain" | "options")
                && (key.trim() != "port" || value.trim() == "53"),
            "不覆盖专用解析配置"
        );
    }
    ensure!(
        !servers.is_empty() && servers.len() <= 3,
        "当前网卡 DNS 配置不适合重试"
    );
    Ok(servers)
}

fn bound_socket(server: IpAddr, index: u32) -> Result<UdpSocket> {
    let (bind, level, option) = if server.is_ipv4() {
        ("0.0.0.0:0", libc::IPPROTO_IP, libc::IP_BOUND_IF)
    } else {
        ("[::]:0", libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
    };
    let socket = UdpSocket::bind(bind)?;
    // 不允许复查请求回到 TUN 中，也不沿用上一个 Wi-Fi 的 DNS。
    let status = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            option,
            (&index as *const u32).cast(),
            size_of::<u32>() as libc::socklen_t,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    socket.connect((server, 53))?;
    socket.set_read_timeout(Some(Duration::from_millis(400)))?;
    Ok(socket)
}

fn is_servfail(request: &[u8], response: &[u8]) -> Result<bool> {
    ensure!(
        response.len() >= request.len()
            && response[..2] == request[..2]
            && response[2] & 0xfa == 0x80
            && response[4..6] == [0, 1]
            && response[12..request.len()] == request[12..],
        "网卡 DNS 回应不匹配或被截断"
    );
    Ok(response[3] & 0x0f == 2)
}

fn check_company(snapshot: &std::path::Path, host: &str) -> Result<()> {
    // 切换企业会单独原子替换快照，不一定重启 TUN。只在重试时读取当前企业地址。
    #[derive(serde::Deserialize)]
    struct Current {
        profile: Probe,
    }
    #[derive(serde::Deserialize)]
    struct Probe {
        tun_checks: crate::config::TunChecks,
    }
    let current: Current =
        serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(snapshot)?))?;
    if let Some(url) = current.profile.tun_checks.company_url {
        let address = crate::speedtest::dial_address(&url)?;
        let (name, _) = address.rsplit_once(':').context("企业地址格式无效")?;
        ensure!(
            !host.eq_ignore_ascii_case(name.trim_end_matches('.')),
            "企业探测地址不允许上游重试"
        );
    }
    Ok(())
}

// mDNSResponder 可把 SERVFAIL、NXDOMAIN 和 NODATA 都折叠为空结果。
// 只有全部物理 DNS 都 SERVFAIL 或超时才允许上游重试。其余回答原样返回。
pub(super) fn physical_answer(
    query: &[u8],
    snapshot: Option<&std::path::Path>,
) -> Result<Option<Vec<u8>>> {
    let (host, end) = question(query)?;
    // 不把内部 TCP 连接的 EDNS Keepalive 附加记录发到 UDP。
    let mut request = query[..end].to_vec();
    request[10..12].fill(0);
    if request[end - 3] == 28 {
        // sing-box 会成对发送 A 和 AAAA 以探测 TCP 复用。此监听只接受 A，明确拒绝探测中的 AAAA。
        request[2] |= 0x80;
        request[3] = 0x85;
        return Ok(Some(request));
    }
    if let Some(snapshot) = snapshot {
        check_company(snapshot, &host)?;
    }
    let uplink = ipv6::physical_uplinks()?
        .into_iter()
        .next()
        .context("没有物理出口")?;
    let interface = format!("{} ({})", uplink.index, uplink.interface);
    let config = output(
        Command::new("/usr/sbin/scutil")
            .arg("--dns")
            .env("LC_ALL", "C"),
    )?;
    let mut response = vec![0; 65535];
    for server in servers(&config, &interface, &host)? {
        let socket = bound_socket(server, uplink.index)?;
        request[..2].copy_from_slice(&(unsafe { libc::arc4random() } as u16).to_be_bytes());
        socket.send(&request)?;
        let n = match socket.recv(&mut response) {
            Ok(n) => n,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => continue,
            Err(e) => return Err(e.into()),
        };
        if !is_servfail(&request, &response[..n])? {
            response.truncate(n);
            response[..2].copy_from_slice(&query[..2]);
            return Ok(Some(response));
        }
    }
    // 等待多台网卡 DNS 超时期间可能切换了企业，发送到公网前按最新快照再判断。
    if let Some(snapshot) = snapshot {
        check_company(snapshot, &host)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const A: &[u8] = b"\x42\x02\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07bailian\x07console\x06aliyun\x03com\x00\x00\x01\x00\x01";

    #[test]
    fn only_servfail_permits_retry_of_an_answer() -> Result<()> {
        let (host, end) = question(A)?;
        assert_eq!(host, "bailian.console.aliyun.com");
        assert_eq!(end, A.len());
        let mut response = A.to_vec();
        response[2] = 0x81;
        for code in [0, 1, 2, 3, 4, 5] {
            response[3] = 0x80 | code;
            assert_eq!(is_servfail(A, &response)?, code == 2);
        }
        response[3] = 0x82;
        for i in [0, 2, 13, end - 1] {
            response[i] ^= 2;
            assert!(is_servfail(A, &response).is_err());
            response[i] ^= 2;
        }
        for len in 0..end {
            assert!(question(&A[..len]).is_err());
            assert!(is_servfail(A, &response[..len]).is_err());
        }
        let mut aaaa = A.to_vec();
        aaaa[end - 3] = 28;
        let refusal = physical_answer(&aaaa, None)?.unwrap();
        assert_eq!(refusal[3] & 15, 5);
        Ok(())
    }

    #[test]
    fn respects_scoped_dns_and_split_domains() -> Result<()> {
        let config = "resolver #1\n nameserver[0] : 172.30.254.2\n\
            resolver #2\n domain : corp.aliyun.com\n nameserver[0] : 10.0.0.1\n\
            DNS configuration (for scoped queries)\n\
            resolver #1\n nameserver[0] : 198.18.10.1\n nameserver[1] : 198.18.20.1\n if_index : 13 (en8)\n\
            resolver #2\n nameserver[0] : 192.168.0.1\n if_index : 16 (en0)\n";
        let host = "bailian.console.aliyun.com";
        let link = "13 (en8)";
        assert_eq!(
            servers(config, link, host)?,
            ["198.18.10.1".parse::<IpAddr>()?, "198.18.20.1".parse()?]
        );
        assert!(servers(config, "16 (en8)", host).is_err());
        assert!(servers(config, link, "corp.aliyun.com").is_err());
        assert!(servers(config, link, "foo.corp.aliyun.com").is_err());
        assert!(servers(&config.replace("198.18.10.1", "127.0.0.1"), link, host).is_err());
        Ok(())
    }

    #[test]
    fn uses_current_company_probe_after_switch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let snapshot = dir.path().join("snapshot.json");
        let mut p: Value = serde_json::from_str(crate::config::DEFAULT_PROFILE)?;
        let host = "bailian.console.aliyun.com";
        for (address, protected) in [
            ("company.example", false),
            ("Bailian.Console.Aliyun.com.", true),
        ] {
            p["tun_checks"] = json!({"company_url":format!("https://{address}:8443/"),"public_url":"https://example.com/"});
            let data = json!({"profile":p,"secret":"","passwords":{},"password_revisions":{}});
            std::fs::write(&snapshot, serde_json::to_vec(&data)?)?;
            assert_eq!(check_company(&snapshot, host).is_err(), protected);
        }
        Ok(())
    }

    #[test]
    fn pending_local_query_does_not_block_other_tcp_ids() -> Result<()> {
        use super::super::{Ports, Queries, Router};
        use std::{
            io::{Read, Write},
            net::{TcpListener, TcpStream},
            thread,
        };

        let dir = tempfile::tempdir()?;
        let snapshot = dir.path().join("snapshot.json");
        std::fs::write(
            &snapshot,
            json!({"profile":{"tun_checks":{
                "company_url":"https://bailian.console.aliyun.com/"
            }}})
            .to_string(),
        )?;
        // 暂不响应本地解析连接。其他 ID 必须能在该连接结束前完成。
        let pending = TcpListener::bind(("127.0.0.1", 0))?;
        let router = Router {
            kernel_pid: std::process::id(),
            api_port: 0,
            secret: String::new(),
            ports: Ports {
                groups: Default::default(),
                uplink: pending.local_addr()?.port(),
                upstream: 0,
            },
            nodes: Default::default(),
            clients: Default::default(),
            queries: Queries::default(),
            snapshot: Some(snapshot),
        };
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let mut client = TcpStream::connect(listener.local_addr()?)?;
        let (server, _) = listener.accept()?;
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        let worker = thread::spawn(move || router.serve(server, crate::config::DIRECT_RETRY));
        let mut batch = Vec::new();
        for id in 0..=9u16 {
            let mut msg = A.to_vec();
            msg[..2].copy_from_slice(&id.to_be_bytes());
            if id != 0 {
                msg[A.len() - 3] = 28;
            }
            batch.extend_from_slice(&(msg.len() as u16).to_be_bytes());
            batch.extend_from_slice(&msg);
        }
        let first = A.len() + 2;
        client.write_all(&batch[..first])?;
        pending.set_nonblocking(true)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let blocked = loop {
            match pending.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(e.into()),
            }
        };
        client.write_all(&batch[first..])?;
        let mut read = || -> Result<(u16, u8)> {
            let mut len = [0; 2];
            client.read_exact(&mut len)?;
            let mut answer = vec![0; u16::from_be_bytes(len) as usize];
            client.read_exact(&mut answer)?;
            assert_eq!(answer.len(), A.len());
            Ok((u16::from_be_bytes([answer[0], answer[1]]), answer[3] & 15))
        };
        let mut replies = (0..9).map(|_| read()).collect::<Result<Vec<_>>>()?;
        replies.sort_unstable();
        assert_eq!(replies, (1..=9).map(|id| (id, 5)).collect::<Vec<_>>());
        drop(blocked);
        assert_eq!(read()?, (0, 2));
        drop(client);
        worker.join().unwrap()
    }
}
