#[cfg(not(windows))]
mod exit_ip;
mod group;
mod latency;

use crate::{Controller, Snapshot, config::RoutingMode};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{Read, Seek},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ExitTestKind {
    Latency,
    Bandwidth,
}

#[derive(Deserialize)]
pub struct PanelExitTest {
    kind: ExitTestKind,
    tag: String,
    url: Option<String>,
    revision: String,
}

pub(crate) fn dial_address(url: &str) -> Result<String> {
    let (scheme, rest) = url.split_once("://").context("延迟测试需要 HTTP(S) 地址")?;
    let port = match scheme {
        "http" => 80,
        "https" => 443,
        _ => bail!("延迟测试需要 HTTP(S) 地址"),
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    ensure!(
        !host.is_empty()
            && !host.contains('@')
            && !host.starts_with(':')
            && !url.contains('\\')
            && !url.chars().any(|c| c.is_control() || c.is_whitespace()),
        "延迟测试需要无凭据的 HTTP(S) 地址"
    );
    if let Some(literal) = host.strip_prefix('[') {
        let (ip, suffix) = literal.split_once(']').context("无效的 IPv6 地址")?;
        ip.parse::<std::net::Ipv6Addr>()
            .context("无效的 IPv6 地址")?;
        if suffix.is_empty() {
            return Ok(format!("{host}:{port}"));
        }
        suffix
            .strip_prefix(':')
            .context("无效的地址端口")?
            .parse::<u16>()
            .context("无效的地址端口")?;
    } else if let Some((name, explicit)) = host.split_once(':') {
        ensure!(!name.is_empty(), "缺少测试主机名");
        explicit.parse::<u16>().context("无效的地址端口")?;
    } else {
        return Ok(format!("{host}:{port}"));
    }
    Ok(host.to_owned())
}

#[cfg(not(windows))]
use crate::platform::macos;
#[cfg(not(windows))]
pub(crate) use macos::kernel;
#[cfg(windows)]
pub(crate) fn kernel() -> Result<std::path::PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("sing-box.exe"))
}

pub fn validate_latency_url(url: &str) -> Result<()> {
    dial_address(url).map(|_| ())
}

pub(crate) fn probe_input(config: &Value) -> Result<std::fs::File> {
    // sing-box 的 stdin 配置源两端均可用，进程终止后匿名文件由系统回收。
    let mut file = crate::layout::tempfile()?;
    serde_json::to_writer(&file, config)?;
    file.rewind()?;
    Ok(file)
}

impl Controller {
    pub fn panel_exit_test(&self, test: PanelExitTest) -> Result<Option<Value>> {
        let text = {
            #[cfg(not(windows))]
            let _lock = self.lock()?;
            self.profile_text()?
        };
        if crate::profile_revision(&text) != test.revision {
            return Ok(None);
        }
        // 用核对过的同一份内容构建出口，测速期间允许用户继续切换订阅或修改密码。
        let snapshot = self.unresolved_snapshot(serde_json::from_str(&text)?)?;
        let result = self
            .node_probe_config(snapshot, &test.tag)
            .and_then(|config| match test.kind {
                ExitTestKind::Latency => {
                    Self::measure_latency(config, &test.tag, test.url.as_deref())
                }
                ExitTestKind::Bandwidth => {
                    Self::measure_bandwidth(config, &test.tag, test.url.as_deref())
                }
            });
        #[cfg(not(windows))]
        let _lock = self.lock()?;
        if crate::profile_revision(&self.profile_text()?) != test.revision {
            return Ok(None);
        }
        result.map(Some)
    }

    fn speed_test_config(&self, tag: &str) -> Result<Value> {
        self.node_probe_config(self.unresolved_snapshot(self.profile()?)?, tag)
    }

    pub(crate) fn node_probe_config(&self, mut snapshot: Snapshot, tag: &str) -> Result<Value> {
        // 只为被测节点读取凭据，沿用正式出口的 DNS、回环绑定和物理网卡选择。
        let p = &mut snapshot.profile;
        p.nodes.retain(|node| node.tag == tag);
        ensure!(
            tag == "direct" || p.nodes.len() == 1,
            "请选择具体出口节点或 direct"
        );
        p.tun = false;
        // 节点测速不启动 TUN，也不依赖独立内网清单中的启动探测地址。
        p.tun_checks.required.clear();
        p.system_proxy = false;
        p.mode = RoutingMode::Rule;
        p.groups.clear();
        p.service_groups = None;
        p.service_policy = None;
        p.routes = Default::default();
        p.selected = None;
        p.fallback = tag.to_owned();
        #[cfg(not(windows))]
        return snapshot.render_probe(macos::LOOPBACK_DEVICE);
        #[cfg(windows)]
        self.windows_probe_config(&snapshot)
    }

    pub fn speed_test(&self, tag: &str, config_url: Option<&str>) -> Result<Value> {
        Self::measure_bandwidth(self.speed_test_config(tag)?, tag, config_url)
    }

    fn measure_bandwidth(config: Value, tag: &str, config_url: Option<&str>) -> Result<Value> {
        let mut command = Command::new(kernel()?);
        command
            .args([
                "tools",
                "networkquality",
                "--disable-color",
                "-c",
                "stdin",
                "--outbound",
                tag,
                "--max-runtime",
                "10",
            ])
            .stdin(probe_input(&config)?);
        if let Some(url) = config_url {
            let host = url
                .strip_prefix("https://")
                .and_then(|s| s.split(['/', '?', '#']).next())
                .unwrap_or_default();
            ensure!(
                !host.is_empty()
                    && !host.contains('@')
                    && !url.contains('\\')
                    && !url.chars().any(|c| c.is_control() || c.is_whitespace()),
                "测速配置需要无凭据的 HTTPS 地址"
            );
            command.args(["--config-url", url]);
        }
        let mut report = crate::layout::tempfile()?;
        let mut child = command
            .stdout(Stdio::null())
            .stderr(report.try_clone()?)
            .spawn()
            .context("无法启动出口测速")?;
        // 内核的 max-runtime 只限制负载阶段。配置下载和空闲延迟采样也需要截止时间。
        let deadline = Instant::now() + Duration::from_secs(45);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill()?;
                child.wait()?;
                bail!("出口 {tag} 的测速超过 45 秒，请检查该出口能否访问测速服务");
            }
            thread::sleep(Duration::from_millis(100));
        };
        report.rewind()?;
        let mut output = String::new();
        report.read_to_string(&mut output)?;
        if !status.success() {
            let reason = output
                .rsplit(['\r', '\n'])
                .find(|s| !s.trim().is_empty())
                .unwrap_or("内核已退出");
            bail!("出口 {tag} 未能完成测速：{reason}");
        }
        let (latency, download, upload) = read_summary(&output)?;
        Ok(json!({"node":tag, "idle_latency_ms":latency, "download":download, "upload":upload}))
    }
}

#[derive(Serialize)]
struct Rate<'a> {
    mbps: f64,
    accuracy: &'a str,
}

fn read_summary(output: &str) -> Result<(u32, Option<Rate<'_>>, Option<Rate<'_>>)> {
    // 上游把进度和最终报告都写入 stderr，只消费分隔线后的完整结果。
    let (_, summary) = output
        .rsplit_once("----------------------------------------")
        .context("内核未返回完整的测速报告")?;
    let field = |key| {
        summary
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
    };
    let latency = field("Idle Latency:")
        .and_then(|s| s.strip_suffix(" ms"))
        .context("测速报告缺少空闲延迟")?
        .parse::<u32>()?;
    let rate = |key| -> Result<Option<Rate<'_>>> {
        let mut parts = field(key).context("测速报告缺少吞吐量")?.split_whitespace();
        let value = parts.next().context("缺少速率")?.parse::<f64>()?;
        let mbps = match parts.next() {
            Some("Gbps") => value * 1_000.0,
            Some("Mbps") => value,
            Some("Kbps") => value / 1_000.0,
            Some("bps") => value / 1_000_000.0,
            _ => bail!("无法识别测速单位"),
        };
        ensure!(parts.next() == Some("Accuracy:"), "测速报告缺少精度");
        let accuracy = parts.next().context("测速报告缺少精度")?;
        ensure!(mbps.is_finite() && mbps >= 0.0, "测速速率无效");
        Ok((mbps > 0.0).then_some(Rate { mbps, accuracy }))
    };
    let download = rate("Download Capacity:")?;
    let upload = rate("Upload Capacity:")?;
    ensure!(
        download.is_some() || upload.is_some(),
        "测速服务未测得有效的上下行吞吐量"
    );
    Ok((latency, download, upload))
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::config::DEFAULT_PROFILE;
    use std::fs;

    #[test]
    fn queued_panel_test_rejects_a_changed_password_or_same_tag_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = Controller::in_directory(dir.path());
        let mut profile: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        profile["nodes"] = json!([{"tag":"node","server":"127.0.0.1","port":1080,
            "username":"test","password":"first"}]);
        fs::write(c.profile_location(), serde_json::to_vec(&profile)?)?;
        let request = || -> Result<PanelExitTest> {
            Ok(serde_json::from_value(
                json!({"kind":"latency","tag":"node",
                "revision":c.panel_state()?["revision"],"url":"http://127.0.0.1/"}),
            )?)
        };
        let pending = request()?;
        profile["nodes"][0]["password"] = json!("second");
        fs::write(c.profile_location(), serde_json::to_vec(&profile)?)?;
        assert!(c.panel_exit_test(pending)?.is_none());

        let pending = request()?;
        profile["nodes"][0]["port"] = json!(1081);
        fs::write(c.profile_location(), serde_json::to_vec(&profile)?)?;
        assert!(c.panel_exit_test(pending)?.is_none());
        Ok(())
    }

    #[test]
    fn probe_uses_only_the_requested_node_while_tun_and_other_groups_are_configured() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let controller = Controller::in_directory(dir.path());
        let mut p: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        p["tun"] = json!(true);
        p["tun_checks"] = json!({"required":["company"]});
        fs::write(
            controller.corp_path(),
            br#"{"domain_suffix":[],"ip_cidr":[],"tun_checks":{"company_url":"https://corp.example/"}}"#,
        )?;
        p["system_proxy"] = json!(true);
        p["mode"] = json!("global");
        p["nodes"] = json!([
            {"tag":"office","server":"127.0.0.1","port":1080,"username":"office","password":"pass"},
            {"tag":"elsewhere","server":"example.org","port":1080,"username":"other"}
        ]);
        p["groups"] =
            json!([{"tag":"group","outbounds":["elsewhere","office"],"selected":"elsewhere"}]);
        p["selected"] = json!("group");
        p["rules"] = json!([{"domain":["office.example"],"outbound":"group"}]);
        p["final"] = json!("group");
        fs::write(controller.profile_location(), serde_json::to_vec(&p)?)?;
        fs::write(controller.path("token"), "a".repeat(32))?;

        let cfg = controller.speed_test_config("office")?;
        assert!(cfg.get("inbounds").is_none() && cfg.get("experimental").is_none());
        assert_eq!(cfg["route"]["final"], "office");
        assert_eq!(cfg["route"]["auto_detect_interface"], true);
        assert_eq!(cfg["route"]["rules"], json!([]));
        let nodes = cfg["outbounds"].as_array().unwrap();
        assert!(
            !nodes
                .iter()
                .any(|n| n["tag"] == "elsewhere" || n["tag"] == "group")
        );
        let office = nodes.iter().find(|n| n["tag"] == "office").unwrap();
        assert_eq!(office["bind_interface"], "lo0");
        assert_eq!(office["password"], "pass");
        let direct = controller.speed_test_config("direct")?;
        assert_eq!(direct["dns"]["final"], "uplink");
        assert_eq!(direct["outbounds"][0]["domain_resolver"], "uplink");
        assert!(controller.speed_test_config("group").is_err());
        assert!(controller.speed_test_config("unknown").is_err());
        Ok(())
    }

    #[test]
    fn only_complete_measurements_are_reported_in_mbps() -> Result<()> {
        let summary = "Download: 99 Mbps\rIdle Latency: 999 ms\n----------------------------------------\nIdle Latency: 42 ms\nDownload Capacity: 1.2 Gbps Accuracy: Medium\nUpload Capacity: 350 Kbps Accuracy: Low\n";
        let (ms, down, up) = read_summary(summary)?;
        assert_eq!(ms, 42);
        assert_eq!(down.unwrap().mbps, 1200.0);
        assert_eq!(up.unwrap().mbps, 0.35);
        assert!(
            read_summary(&summary.replace("350 Kbps", "0 bps"))?
                .2
                .is_none()
        );
        assert!(
            read_summary(
                &summary
                    .replace("350 Kbps", "0 bps")
                    .replace("1.2 Gbps", "0 Mbps")
            )
            .is_err()
        );
        assert!(read_summary("Download: 99 Mbps\rIdle Latency: 999 ms").is_err());
        Ok(())
    }
}
