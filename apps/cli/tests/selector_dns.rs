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

#[path = "../../../tests/support/rule_pack.rs"]
mod rule_pack;

fn attach_pack(snapshot: &mut Snapshot) -> Result<()> {
    let mut doc = serde_json::to_value(&snapshot.profile)?;
    rule_pack::attach_pack(&mut doc, false);
    snapshot.profile = serde_json::from_value(doc)?;
    Ok(())
}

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
            "real_ip_domains":["real.wayloom.test"],"system_rules":[],"rules":[
                {"domain_suffix":["wayloom.test"],"outbound":"direct"},
                {"ip_cidr":["127.0.0.1/32"],"outbound":"exit"}],"final":"direct"}),
        )?,
        secret: "0123456789abcdef0123456789abcdef".into(),
        passwords: Default::default(),
        password_revisions: Default::default(),
    };
    attach_pack(&mut snapshot)?;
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
    let reserve = (0..5)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let port = |i: usize| reserve[i].local_addr().map(|a| a.port());
    let (mixed, api, origin, unavailable) = (port(0)?, port(1)?, port(2)?, port(3)?);
    let remote_port = port(4)?;
    let silent_dns = UdpSocket::bind(("127.0.0.1", 0))?;
    let origin_v6 = TcpListener::bind(("::1", 0))?.local_addr()?.port();
    fs::write(dir.path().join("lookup.txt"), "local-address-match")?;
    drop(reserve);
    let mut origins = Vec::new();
    for (ip, port) in [("127.0.0.1", origin), ("::1", origin_v6)] {
        origins.push(Kernel(
            Command::new("/usr/bin/python3")
                .args(["-m", "http.server", &port.to_string(), "--bind", ip])
                .current_dir(dir.path())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        ));
    }
    // 这个 SOCKS 出口只能按域名解析 upstream-only.test，避免把旧的探测地址误判为正常回退。
    let remote_config = dir.path().join("remote.json");
    fs::write(
        &remote_config,
        serde_json::to_vec(&json!({
            "inbounds":[{"type":"socks","listen":"127.0.0.1","listen_port":remote_port}],
            "dns":{"servers":[{"type":"hosts","tag":"remote","predefined":{"upstream-only.test":"127.0.0.1"}}]},
            "outbounds":[{"type":"direct","domain_resolver":"remote"}]
        }))?,
    )?;
    let _remote = Kernel(
        Command::new(&kernel)
            .args(["run", "-c"])
            .arg(remote_config)
            .current_dir(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    for (policy, no_resolve, dropped_dns) in [
        (Template::Original, false, false),
        (Template::Original, true, false),
        (Template::Basic, false, false),
        (Template::China, false, false),
        (Template::Services, false, false),
        (Template::Basic, false, true),
    ] {
        let proxy_port = if matches!(policy, Template::Original | Template::Services) {
            unavailable
        } else {
            remote_port
        };
        let mut s = Snapshot {
            profile: serde_json::from_value(
                json!({"tun":false,"system_proxy":false,"mixed_port":mixed,"api_port":api,
                "nodes":[{"tag":"otherwise","server":"127.0.0.1","port":proxy_port}],
                "rules":[{"source":"import","ip_cidr":["127.0.0.1/32"],"outbound":"direct","no_resolve":no_resolve}],
                "final":"otherwise"}),
            )?,
            secret: "0123456789abcdef0123456789abcdef".into(),
            passwords: Default::default(),
            password_revisions: Default::default(),
        };
        if matches!(policy, Template::China | Template::Services) {
            attach_pack(&mut s)?;
        }
        if policy == Template::Services {
            s.profile.service_groups = Some(serde_json::from_value(json!({"Other":"otherwise"}))?);
            s.profile.service_rules = Some(serde_json::from_value(json!([{"outbound":"Other"}]))?);
            s.profile.fallback = "direct".into();
            // 这条 CIDR 触发解析但不命中，后续私网规则必须检查整组应答。
            s.profile.routes.ordinary =
                serde_json::from_value(json!([{"ip_cidr":["203.0.113.0/24"],"action":"reject"}]))?;
        } else if policy != Template::Original {
            template_rules(&mut s.profile, policy)?;
            s.profile.lan_probe_domains = [
                "lookup.test",
                "ipv6-only.test",
                "upstream-only.test",
                "mixed-answers.test",
                "www.baidu.com",
            ]
            .map(String::from)
            .into();
        }
        let mut cfg = s.render_in(dir.path())?;
        for server in cfg["dns"]["servers"].as_array_mut().unwrap() {
            let local = server["tag"] == "uplink";
            if local && dropped_dns {
                *server = json!({"type":"udp","tag":"uplink","server":"127.0.0.1","server_port":silent_dns.local_addr()?.port()});
                continue;
            }
            let names = if policy == Template::Services {
                json!({"all-private.wayloom-check.net":"127.0.0.1",
                    "mixed.wayloom-check.net":["127.0.0.1","192.0.2.1"]})
            } else if policy == Template::Original {
                json!({"lookup.test":"127.0.0.1","upstream-only.test":"127.0.0.1"})
            } else if local {
                json!({"lookup.test":["127.0.0.1","2001:db8::1"], "ipv6-only.test":["192.0.2.1","::1"], "unlisted.test":"127.0.0.1",
                    "www.baidu.com":["127.0.0.1","192.0.2.1"], "mixed-answers.test":["127.0.0.1","192.0.2.1"]})
            } else {
                json!({"lookup.test":"2001:db8::2"})
            };
            *server = json!({"type":"hosts","tag":server["tag"],"predefined":names});
        }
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
            || std::net::TcpStream::connect(("::1", origin_v6)).is_err()
            || std::net::TcpStream::connect(("127.0.0.1", remote_port)).is_err()
        {
            ensure!(
                Instant::now() < deadline && process.0.try_wait()?.is_none(),
                "隔离端口未就绪"
            );
            thread::sleep(Duration::from_millis(40));
        }
        let mut checks = vec![("http", "upstream-only.test", !no_resolve)];
        if policy == Template::Services {
            checks = vec![
                ("socks5h", "all-private.wayloom-check.net", true),
                ("socks5h", "mixed.wayloom-check.net", false),
                ("http", "127.0.0.1", true),
            ];
        } else if !dropped_dns {
            checks.extend([
                ("socks5h", "lookup.test", !no_resolve),
                ("http", "lookup.test", !no_resolve),
            ]);
            if policy != Template::Original {
                checks.extend([
                    ("socks5h", "ipv6-only.test", true),
                    ("http", "unlisted.test", false),
                    ("socks5h", "mixed-answers.test", false),
                    ("http", "www.baidu.com", policy == Template::China),
                ]);
            }
        }
        for (scheme, domain, expected) in checks {
            let target_port = if domain == "ipv6-only.test" {
                origin_v6
            } else {
                origin
            };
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
                    &format!("{scheme}://127.0.0.1:{mixed}"),
                    &format!("http://{domain}:{target_port}/lookup.txt"),
                ])
                .output()?;
            assert_eq!(
                response.status.success() && response.stdout == b"local-address-match",
                expected,
                "{scheme}://{domain}，模板 {}",
                serde_json::to_value(policy)?
            );
        }
    }
    Ok(())
}

#[test]
fn live_clash_selection_changes_the_resolver_for_the_same_question() -> Result<()> {
    exercise_selector_dns(0)
}

#[test]
#[ignore = "显式运行回环 DNS 基准，避免并行测试干扰时延"]
fn large_subscription_dns_latency() -> Result<()> {
    exercise_selector_dns(512)
}

fn exercise_selector_dns(extra_nodes: usize) -> Result<()> {
    let (controller, kernel) = test_binaries();
    let dir = tempfile::tempdir()?;
    let api = TcpListener::bind(("127.0.0.1", 0))?;
    let mixed = TcpListener::bind(("127.0.0.1", 0))?;
    let dns = UdpSocket::bind(("127.0.0.1", 0))?;
    let dns_port = dns.local_addr()?.port();
    let port = api.local_addr()?.port();
    let mut snapshot = Snapshot {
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
    for index in 0..extra_nodes {
        let mut node = snapshot.profile.nodes[0].clone();
        node.tag = format!("bench-{index}");
        snapshot.profile.nodes.push(node);
    }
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
    if extra_nodes > 0 {
        let socket = UdpSocket::bind(("127.0.0.1", 0))?;
        socket.connect(("127.0.0.1", dns_port))?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        // 与上面的 TTL 验收使用同一个 DNS 入口，计时只覆盖发包到收到应答。
        let mut query =
            b"\0\0\x01\0\0\x01\0\0\0\0\0\0\x04real\x0dwayloom-check\x04test\0\0\x01\0\x01".to_vec();
        let mut answer = [0; 512];
        let mut samples = Vec::new();
        for id in 1..=50u16 {
            query[..2].copy_from_slice(&id.to_be_bytes());
            let start = Instant::now();
            socket.send(&query)?;
            let size = socket.recv(&mut answer)?;
            let elapsed = start.elapsed();
            ensure!(
                size >= 16
                    && answer[..2] == query[..2]
                    && answer[2] & 0x80 != 0
                    && answer[3] & 15 == 0
                    && answer[6..8] == [0, 1]
                    && answer[size - 4..size] == [192, 0, 2, 72],
                "回环 DNS 应答与查询不符"
            );
            samples.push(elapsed);
        }
        samples.sort();
        println!(
            "{} 个节点，50 次回环 UDP DNS 往返，P50 {:?}，P95 {:?}",
            extra_nodes + 1,
            samples[24],
            samples[47]
        );
    }
    Ok(())
}
