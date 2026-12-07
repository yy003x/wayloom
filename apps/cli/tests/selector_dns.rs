use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpListener,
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

#[test]
fn local_http_and_socks_clients_use_the_configured_shadowsocks_exit() -> Result<()> {
    let app = std::env::var_os("WAYLOOM_TEST_APP").map(std::path::PathBuf::from);
    let controller = app
        .as_ref()
        .map(|p| p.join("Contents/Helpers/wayloom"))
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wayloom").into());
    let kernel = app
        .as_ref()
        .map(|p| p.join("Contents/Helpers/sing-box"))
        .unwrap_or_else(|| "/opt/homebrew/opt/sing-box/bin/sing-box".into());
    let dir = tempfile::tempdir()?;
    let listeners = (0..4)
        .map(|_| TcpListener::bind(("127.0.0.1", 0)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let ports = listeners
        .iter()
        .map(|s| s.local_addr().map(|a| a.port()))
        .collect::<std::io::Result<Vec<_>>>()?;
    let (mixed, api, upstream, origin) = (ports[0], ports[1], ports[2], ports[3]);
    let method = "aes-256-gcm";
    let password = "isolated-loopback-test";
    let mut snapshot = Snapshot {
        profile: serde_json::from_value(
            json!({"tun":false,"system_proxy":false,"mixed_port":mixed,"api_port":api,
            "nodes":[{"tag":"exit","protocol":"shadowsocks","server":"127.0.0.1","port":upstream,"options":{"method":method},"password":password}],
            "rules":[],"local_rules":[{"ip_cidr":["127.0.0.1/32"],"outbound":"exit"}],"final":"direct"}),
        )?,
        secret: "0123456789abcdef0123456789abcdef".into(),
        passwords: Default::default(),
    };
    template_rules(&mut snapshot.profile, Template::China)?;
    let client = dir.path().join("client.json");
    fs::write(
        &client,
        serde_json::to_vec(&snapshot.render_in(dir.path())?)?,
    )?;
    let server = dir.path().join("server.json");
    fs::write(
        &server,
        serde_json::to_vec(
            &json!({"inbounds":[{"type":"shadowsocks","listen":"127.0.0.1","listen_port":upstream,"method":method,"password":password}],"outbounds":[{"type":"direct"}]}),
        )?,
    )?;
    fs::write(dir.path().join("probe.txt"), "wayloom-through-proxy")?;
    drop(listeners);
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
    let request = |scheme: &str| -> Result<bool> {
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
                &format!("http://127.0.0.1:{origin}/probe.txt"),
            ])
            .output()?;
        Ok(response.status.success() && response.stdout == b"wayloom-through-proxy")
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    while !request("http")? {
        ensure!(
            Instant::now() < deadline
                && local.0.try_wait()?.is_none()
                && exit.0.try_wait()?.is_none(),
            "隔离代理未就绪"
        );
        thread::sleep(Duration::from_millis(100));
    }
    ensure!(request("socks5h")?, "SOCKS5 数据面未返回目标内容");
    exit.0.kill()?;
    exit.0.wait()?;
    ensure!(
        !request("http")?,
        "个人规则的 Shadowsocks 出口停止后流量意外直连"
    );
    Ok(())
}

#[test]
fn address_rule_controls_a_domain_sent_to_the_mixed_port() -> Result<()> {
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
        };
        let mut cfg = s.render_in(dir.path())?;
        cfg["dns"]["servers"][0] = json!({"type":"hosts","tag":"upstream",
            "predefined":{"lookup.test":"127.0.0.1"}});
        let config = dir.path().join("client.json");
        fs::write(&config, serde_json::to_vec(&cfg)?)?;
        let mut process = Kernel(
            Command::new("/opt/homebrew/opt/sing-box/bin/sing-box")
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
    let dir = tempfile::tempdir()?;
    let api = TcpListener::bind(("127.0.0.1", 0))?;
    let mixed = TcpListener::bind(("127.0.0.1", 0))?;
    let port = api.local_addr()?.port();
    let snapshot = Snapshot {
        profile: serde_json::from_value(json!({
            "tun":false,"system_proxy":false,"mixed_port":mixed.local_addr()?.port(),"api_port":port,
            "nodes":[{"tag":"office","server":"127.0.0.1","port":1080}],
            "groups":[{"tag":"work","outbounds":["direct","office"],"selected":"direct"}],
            "selected":"work","final":"selected","rules":[]
        }))?,
        secret: "0123456789abcdef0123456789abcdef".into(),
        passwords: Default::default(),
    };
    let mut config = snapshot.render()?;
    // 使用内核自己的 hosts 传输给两条线路分配不同的真实 DNS 应答，不依赖公网或本机 TUN。
    for server in config["dns"]["servers"].as_array_mut().unwrap() {
        let address = match server["tag"].as_str() {
            Some("uplink") => "192.0.2.71",
            Some("upstream") => "192.0.2.72",
            _ => continue,
        };
        *server =
            json!({"type":"hosts","tag":server["tag"],"predefined":{"wayloom-check.test":address}});
    }
    let path = dir.path().join("runtime.json");
    fs::write(&path, serde_json::to_vec(&config)?)?;
    drop((api, mixed));
    let mut child = Kernel(
        Command::new(env!("CARGO_BIN_EXE_wayloom"))
            .args(["service-run", "/opt/homebrew/opt/sing-box/bin/sing-box"])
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
    }
    Ok(())
}
