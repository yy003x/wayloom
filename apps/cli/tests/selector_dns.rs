use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    net::{TcpListener, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use wayloom_backend::Snapshot;
use wayloom_backend::imports::{Template, template_rules};

struct Kernel(Child);
impl Drop for Kernel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn test_binaries() -> (PathBuf, PathBuf) {
    let app = std::env::var_os("WAYLOOM_TEST_APP").map(PathBuf::from);
    let controller = app
        .as_ref()
        .map(|p| p.join("Contents/Helpers/wayloom"))
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wayloom").into());
    let kernel = app
        .as_ref()
        .map(|p| p.join("Contents/Helpers/sing-box"))
        .unwrap_or_else(|| "/opt/homebrew/opt/sing-box/bin/sing-box".into());
    (controller, kernel)
}

#[test]
fn local_http_and_socks_clients_use_the_configured_shadowsocks_exit() -> Result<()> {
    let (controller, kernel) = test_binaries();
    let dir = tempfile::tempdir()?;
    let listeners = (0..4)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let ports = listeners
        .iter()
        .map(|s| s.local_addr().map(|a| a.port()))
        .collect::<std::io::Result<Vec<_>>>()?;
    let (mixed, api, upstream, origin) = (ports[0], ports[1], ports[2], ports[3]);
    let dns_listener = UdpSocket::bind(("127.0.0.1", 0))?;
    let dns_port = dns_listener.local_addr()?.port();
    let method = "aes-256-gcm";
    let password = "isolated-loopback-test";
    let mut snapshot = Snapshot {
        profile: serde_json::from_value(
            json!({"tun":true,"system_proxy":false,"mixed_port":mixed,"api_port":api,
            "nodes":[{"tag":"exit","protocol":"shadowsocks","server":"127.0.0.1","port":upstream,"options":{"method":method},"password":password}],
            "real_ip_domains":["real.wayloom.test"],"rules":[],"local_rules":[
                {"domain_suffix":["wayloom.test"],"outbound":"direct"},
                {"ip_cidr":["127.0.0.1/32"],"outbound":"exit"}],"final":"direct"}),
        )?,
        secret: "0123456789abcdef0123456789abcdef".into(),
        passwords: Default::default(),
        password_revisions: Default::default(),
    };
    template_rules(&mut snapshot.profile, Template::China)?;
    let mut runtime = snapshot.render_in(dir.path())?;
    // 通过回环端口送入 DNS 查询，保留生成的 DNS 与业务分流规则。
    let tun = runtime["inbounds"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|i| i["tag"] == "tun")
        .unwrap();
    *tun = json!({"type":"direct","tag":"tun","listen":"127.0.0.1","listen_port":dns_port,
        "network":"udp","override_port":53});
    let uplink = runtime["dns"]["servers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["tag"] == "uplink")
        .unwrap();
    *uplink = json!({"type":"hosts","tag":"uplink","predefined":{
        "real.wayloom.test":"127.0.0.1","mapped.wayloom.test":"127.0.0.1"}});
    let client = dir.path().join("client.json");
    fs::write(&client, serde_json::to_vec(&runtime)?)?;
    let server = dir.path().join("server.json");
    fs::write(
        &server,
        serde_json::to_vec(
            &json!({"inbounds":[{"type":"shadowsocks","listen":"127.0.0.1","listen_port":upstream,"network":"tcp","method":method,"password":password}],"outbounds":[{"type":"direct"}]}),
        )?,
    )?;
    fs::write(dir.path().join("probe.txt"), "wayloom-through-proxy")?;
    drop((listeners, dns_listener));
    let _origin = Kernel(
        Command::new("/usr/bin/python3")
            .args([
                "-m",
                "http.server",
                &origin.to_string(),
                "--bind",
                "127.0.0.1",
            ])
            .current_dir(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut exit = Kernel(
        Command::new(&kernel)
            .args(["run", "-c"])
            .arg(server)
            .current_dir(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut local = Kernel(
        Command::new(controller)
            .arg("service-run")
            .arg(kernel)
            .arg(client)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .spawn()?,
    );
    let request = |scheme: &str, address: &str| -> Result<bool> {
        let response = Command::new("/usr/bin/curl")
            .args([
                "-q",
                "--noproxy",
                "",
                "--fail",
                "--silent",
                "--max-time",
                "3",
                "--proxy",
                &format!("{scheme}://127.0.0.1:{mixed}"),
                &format!("http://{address}:{origin}/probe.txt"),
            ])
            .output()?;
        Ok(response.status.success() && response.stdout == b"wayloom-through-proxy")
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    while !request("http", "127.0.0.1")? {
        ensure!(
            Instant::now() < deadline
                && local.0.try_wait()?.is_none()
                && exit.0.try_wait()?.is_none(),
            "隔离代理未就绪"
        );
        thread::sleep(Duration::from_millis(100));
    }
    ensure!(
        request("socks5h", "127.0.0.1")?,
        "SOCKS5 数据面未返回目标内容"
    );
    exit.0.kill()?;
    exit.0.wait()?;
    ensure!(
        !request("http", "127.0.0.1")?,
        "个人规则的 Shadowsocks 出口停止后流量意外直连"
    );
    // 同一条域名规则应始终直连。客户端拿 DNS 给的地址建立连接，停用的代理无法代转。
    for (name, real_ip) in [
        ("real.wayloom.test.", true),
        ("mapped.wayloom.test.", false),
    ] {
        let reply = Command::new("/usr/bin/dig")
            .args([
                "@127.0.0.1",
                "-p",
                &dns_port.to_string(),
                "+short",
                "+tries=1",
                "+time=2",
                name,
                "A",
            ])
            .output()?;
        let address = std::str::from_utf8(&reply.stdout)?.trim();
        ensure!(
            reply.status.success()
                && if real_ip {
                    address == "127.0.0.1"
                } else {
                    address.starts_with("198.19.")
                },
            "{name} A 应答异常：{address}"
        );
        ensure!(request("socks5h", address)?, "{name} 连接未命中直连出口");
    }
    Ok(())
}

#[test]
fn address_rule_controls_a_domain_sent_to_the_mixed_port() -> Result<()> {
    let (_, kernel) = test_binaries();
    let dir = tempfile::tempdir()?;
    let reserve = (0..4)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let port = |i: usize| reserve[i].local_addr().map(|a| a.port());
    let (mixed, api, origin, unavailable) = (port(0)?, port(1)?, port(2)?, port(3)?);
    fs::write(dir.path().join("lookup.txt"), "local-address-match")?;
    drop(reserve);
    let _origin = Kernel(
        Command::new("/usr/bin/python3")
            .args([
                "-m",
                "http.server",
                &origin.to_string(),
                "--bind",
                "127.0.0.1",
            ])
            .current_dir(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    for no_resolve in [false, true] {
        let s = Snapshot {
            profile: serde_json::from_value(
                json!({"tun":false,"system_proxy":false,"mixed_port":mixed,"api_port":api,
                "nodes":[{"tag":"otherwise","server":"127.0.0.1","port":unavailable}],
                "rules":[{"ip_cidr":["127.0.0.1/32"],"outbound":"direct","no_resolve":no_resolve}],
                "final":"otherwise"}),
            )?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: Default::default(),
            password_revisions: Default::default(),
        };
        let mut cfg = s.render_in(dir.path())?;
        cfg["dns"]["servers"][0] = json!({"type":"hosts","tag":"upstream",
            "predefined":{"lookup.test":"127.0.0.1"}});
        let config = dir.path().join("client.json");
        fs::write(&config, serde_json::to_vec(&cfg)?)?;
        let mut process = Kernel(
            Command::new(&kernel)
                .args(["run", "-c"])
                .arg(&config)
                .current_dir(dir.path())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::net::TcpStream::connect(("127.0.0.1", mixed)).is_err()
            || std::net::TcpStream::connect(("127.0.0.1", origin)).is_err()
        {
            ensure!(
                Instant::now() < deadline && process.0.try_wait()?.is_none(),
                "隔离端口未就绪"
            );
            thread::sleep(Duration::from_millis(40));
        }
        let response = Command::new("/usr/bin/curl")
            .args([
                "-q",
                "--noproxy",
                "",
                "--silent",
                "--fail",
                "--max-time",
                "3",
                "--proxy",
                &format!("socks5h://127.0.0.1:{mixed}"),
                &format!("http://lookup.test:{origin}/lookup.txt"),
            ])
            .output()?;
        assert_eq!(
            response.status.success() && response.stdout == b"local-address-match",
            !no_resolve
        );
    }
    Ok(())
}

#[test]
fn live_clash_selection_changes_the_resolver_for_the_same_question() -> Result<()> {
    let (controller, kernel) = test_binaries();
    let dir = tempfile::tempdir()?;
    let api = TcpListener::bind(("127.0.0.1", 0))?;
    let mixed = TcpListener::bind(("127.0.0.1", 0))?;
    let dns = UdpSocket::bind(("127.0.0.1", 0))?;
    let dns_port = dns.local_addr()?.port();
    let port = api.local_addr()?.port();
    let snapshot = Snapshot {
        profile: serde_json::from_value(json!({
            "tun":true,"system_proxy":false,"mixed_port":mixed.local_addr()?.port(),"api_port":port,
            "nodes":[{"tag":"office","server":"127.0.0.1","port":1080}],
            "groups":[{"tag":"work","outbounds":["direct","office"],"selected":"direct"}],
            "selected":"work","final":"selected","real_ip_domains":["real.wayloom-check.test"],
            "rules":[{"domain":["real.wayloom-check.test"],"outbound":"selected"}]
        }))?,
        secret: "0123456789abcdef0123456789abcdef".into(),
        passwords: Default::default(),
        password_revisions: Default::default(),
    };
    let mut config = snapshot.render()?;
    // 用回环 UDP 入口读取客户端实际收到的 TTL。
    config["inbounds"][1] = json!({"type":"direct","tag":"tun","network":"udp",
        "listen":"127.0.0.1","listen_port":dns_port,"override_port":53});
    // 使用内核自己的 hosts 传输给两条线路分配不同的真实 DNS 应答，不依赖公网或本机 TUN。
    for server in config["dns"]["servers"].as_array_mut().unwrap() {
        let address = match server["tag"].as_str() {
            Some("uplink") => "192.0.2.71",
            Some("upstream") => "192.0.2.72",
            _ => continue,
        };
        *server = json!({"type":"hosts","tag":server["tag"],"predefined":{
            "wayloom-check.test":address,"real.wayloom-check.test":address}});
    }
    let path = dir.path().join("runtime.json");
    fs::write(&path, serde_json::to_vec(&config)?)?;
    drop((api, mixed, dns));
    let mut child = Kernel(
        Command::new(controller)
            .arg("service-run")
            .arg(kernel)
            .arg(&path)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .spawn()?,
    );
    let request = |path: &str, args: &[&str]| -> Result<Vec<u8>> {
        let out = Command::new("/usr/bin/curl")
            .args([
                "-q",
                "--noproxy",
                "*",
                "-fsS",
                "--max-time",
                "8",
                "-H",
                "Authorization: Bearer 0123456789abcdef0123456789abcdef",
            ])
            .args(args)
            .arg(format!("http://127.0.0.1:{port}/{path}"))
            .output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(out.stdout)
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while request("version", &[]).is_err() {
        ensure!(
            child.0.try_wait()?.is_none() && Instant::now() < deadline,
            "隔离内核未启动：{}",
            fs::read_to_string(dir.path().join("service.log")).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(60));
    }
    for (group, selection, expected) in [
        ("work", "direct", "192.0.2.71"),
        ("work", "office", "192.0.2.72"),
        ("selected", "direct", "192.0.2.71"),
        ("selected", "work", "192.0.2.72"),
    ] {
        request(
            &format!("proxies/{group}"),
            &[
                "-X",
                "PUT",
                "-H",
                "Content-Type: application/json",
                "-d",
                &json!({"name":selection}).to_string(),
            ],
        )?;
        let reply: Value = serde_json::from_slice(
            &request("dns/query?name=wayloom-check.test&type=A", &[]).with_context(|| {
                fs::read_to_string(dir.path().join("service.log")).unwrap_or_default()
            })?,
        )?;
        assert_eq!(reply["Answer"][0]["data"], expected, "{reply}");
        let name = "real.wayloom-check.test.";
        let answer = Command::new("/usr/bin/dig")
            .args([
                "@127.0.0.1",
                "-p",
                &dns_port.to_string(),
                "+tries=1",
                "+time=2",
                "+noall",
                "+answer",
                name,
                "A",
            ])
            .output()?;
        let records = std::str::from_utf8(&answer.stdout)?;
        ensure!(
            answer.status.success()
                && records
                    .split_whitespace()
                    .eq([name, "1", "IN", "A", expected]),
            "{group} 切换到 {selection} 后，预期地址 {expected}、TTL 1，收到 {records}"
        );
    }
    Ok(())
}
