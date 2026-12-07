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

struct Kernel(Child);
impl Drop for Kernel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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
