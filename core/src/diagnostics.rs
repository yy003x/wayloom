use crate::{Controller, Profile, Snapshot, config::RoutingMode, speedtest::kernel};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{Read, Seek},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

impl Profile {
    fn routes_to(&self, target: &str) -> bool {
        !target.is_empty()
            && (self.effective_fallback() == target
                || (target == "direct" && self.has_corplink_tun_bypass())
                || (self.mode.is_rule() && self.routes.ordered().any(|r| r.outbound == target)))
    }

    pub(crate) fn exit_ip_targets(&self) -> Vec<&str> {
        match self.mode {
            RoutingMode::Direct => return vec!["direct"],
            RoutingMode::Global => return vec![self.default_selection()],
            RoutingMode::Rule => {}
        }
        let mut routed = Vec::new();
        for tag in std::iter::once(self.fallback.as_str())
            .chain(self.routes.ordered().map(|r| r.outbound.as_str()))
        {
            if !tag.is_empty() && tag != "direct" && !routed.contains(&tag) {
                routed.push(tag);
            }
        }
        // 分流可以同时引用多个独立选择器。固定路由的节点没有组内选择，不挤占所选出口的位置。
        let groups: Vec<_> = routed
            .iter()
            .copied()
            .filter(|tag| *tag == "selected" || self.groups.iter().any(|g| g.tag == *tag))
            .collect();
        if !groups.is_empty() {
            groups
        } else if routed.is_empty() {
            vec!["direct"]
        } else {
            routed
        }
    }
}

pub(crate) fn outbound_chain<'a>(state: &'a Value, mut tag: &'a str) -> Result<Vec<&'a str>> {
    let proxies = state["proxies"].as_object().context("控制端未返回出口组")?;
    let mut chain = Vec::new();
    loop {
        ensure!(!chain.contains(&tag), "出口组选择形成循环");
        chain.push(tag);
        if tag == "direct" {
            return Ok(chain);
        }
        let proxy = proxies
            .get(tag)
            .with_context(|| format!("控制端缺少出口 {tag}"))?;
        match proxy["now"].as_str() {
            Some("") => anyhow::bail!("出口组 {tag} 尚未选中节点"),
            Some(next) => tag = next,
            None => return Ok(chain),
        }
    }
}

fn trace(config: Value, node: &str) -> Result<String> {
    // 所有探测使用同一固定 TLS 端点，只接受限定大小、有正确主机名的单个公网地址。
    let mut result = crate::layout::tempfile()?;
    let mut child = Command::new(kernel()?)
        .args(["tools", "fetch", "--disable-color", "-c", "stdin"])
        .args(["--outbound", node, "https://one.one.one.one/cdn-cgi/trace"])
        .stdin(crate::speedtest::probe_input(&config)?)
        .stdout(result.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let until = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(exit) = child.try_wait()? {
            ensure!(exit.success(), "出口 {node} 查询失败（{exit}）");
            break;
        }
        if Instant::now() >= until || result.metadata()?.len() > 4096 {
            let _ = child.kill();
            child.wait()?;
            bail!("出口 IP 查询超时或响应过大");
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    ensure!(result.metadata()?.len() <= 4096, "出口 IP 响应过大");
    result.rewind()?;
    let mut data = String::new();
    result.read_to_string(&mut data)?;
    let mut ips = data.lines().filter_map(|l| l.strip_prefix("ip="));
    let ip: std::net::IpAddr = ips.next().context("探测响应缺少 IP")?.parse()?;
    ensure!(
        ips.next().is_none() && data.lines().any(|l| l == "h=one.one.one.one"),
        "出口探测响应无效"
    );
    Ok(ip.to_string())
}

fn matching_connection(connections: &Value, host: &str, network: &str) -> Option<Value> {
    let ip = host.parse::<std::net::IpAddr>().ok();
    let row = connections["connections"].as_array()?.iter().filter(|row| {
        let meta = &row["metadata"];
        meta["network"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(network))
            && (meta["host"].as_str().is_some_and(|h| h.trim_end_matches('.').eq_ignore_ascii_case(host))
                || ip.is_some_and(|expected| meta["destinationIP"].as_str()
                    .and_then(|v| v.parse::<std::net::IpAddr>().ok()) == Some(expected)))
    }).max_by_key(|row| row["start"].as_str())?;
    let chain: Vec<_> = row["chains"].as_array().into_iter().flatten().rev()
        .filter_map(Value::as_str).collect();
    Some(json!({"chain":chain, "rule":row["rule"], "payload":row["rulePayload"]}))
}

fn rule_probe(
    running: &Profile,
    state: &Value,
    revision: &str,
    connection: &Value,
    query: &Value,
) -> Result<Option<Value>> {
    ensure!(
        query["rule_revision"] == running.rule_revision()?,
        "已保存配置与运行快照不同，请应用配置后再检测出口 IP"
    );
    let observed = connection["chain"].as_array();
    let target = if connection.is_null() {
        query["outlet"].as_str()
    } else {
        observed.and_then(|chain| chain.first()).and_then(Value::as_str)
    };
    let Some(target) = target else { return Ok(None) };
    ensure!(running.with_services()?.routes_to(target), "当前运行配置未使用这个出口");
    let chain = outbound_chain(state, target)?;
    // 活动连接保留建连时的链，测速组切换后不能把新节点的 IP 标给旧连接。
    if let Some(observed) = observed {
        ensure!(chain.iter().copied().eq(observed.iter().filter_map(Value::as_str)),
            "建连后出口已切换，无法复测这条连接的出口 IP");
    }
    Ok(Some(json!({"target":target, "revision":revision, "chain":chain})))
}

#[cfg(test)]
mod lookup_tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn company_failure_keeps_other_health_targets() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = crate::platform::storage::open(home.path())?;
        std::fs::write(ctl.corp_path(), "[broken")?;
        let live = json!({"tun_checks":{"company_url":"https://stale.test/",
            "domestic_url":"https://domestic.test/", "overseas_url":"https://overseas.test/" }});
        let (targets, errors) = ctl.health_targets(&live, RoutingMode::Rule)?;
        assert_eq!(targets.iter().map(|v| v["id"].as_str().unwrap()).collect::<Vec<_>>(),
                   ["overseas", "domestic", "public"]);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["id"], "company");
        assert_eq!(errors[0]["result"]["state"], "failed");
        Ok(())
    }

    #[test]
    fn observed_route_uses_the_queried_host_and_protocol_and_preserves_chain_order() {
        let rows = json!({"connections":[
            {"metadata":{"host":"sub.api.test","network":"tcp"},"chains":["other"]},
            {"metadata":{"host":"api.test","network":"udp"},"chains":["udp"]},
            {"metadata":{"host":"API.TEST.","network":"tcp","destinationIP":"2001:db8::1"},
             "chains":["node","group","Anthropic"],"rule":"service rule"}
        ]});
        let row = matching_connection(&rows, "api.test", "tcp").unwrap();
        assert_eq!(row["chain"], json!(["Anthropic","group","node"]));
        assert_eq!(row["rule"], "service rule");
        assert_eq!(matching_connection(&rows, "2001:0db8::1", "tcp"), Some(row));
        assert!(matching_connection(&rows, "test", "tcp").is_none());
    }

    #[test]
    fn predicted_probe_requires_the_same_route_and_endpoint_snapshot() -> Result<()> {
        let mut running: Profile = serde_json::from_str(crate::config::DEFAULT_PROFILE)?;
        running.nodes = serde_json::from_value(json!([{"tag":"proxy","server":"192.0.2.1","port":1080}]))?;
        running.fallback = "proxy".into();
        let state = json!({"proxies":{"proxy":{}}});
        let query = |saved: &Profile| -> Result<Value> {
            Ok(json!({"outlet":"proxy","rule_revision":saved.rule_revision()?}))
        };
        let selected = rule_probe(&running, &state, "1", &Value::Null, &query(&running)?)?;
        assert_eq!(selected.unwrap()["chain"], json!(["proxy"]));
        let mut saved = running.clone();
        saved.nodes[0].server = "192.0.2.2".into();
        assert!(rule_probe(&running, &state, "1", &Value::Null, &query(&saved)?)
            .unwrap_err().to_string().contains("运行快照不同"));
        Ok(())
    }

    #[test]
    fn global_tun_accepts_the_observed_corplink_bypass() -> Result<()> {
        let mut p: Profile = serde_json::from_str(crate::config::DEFAULT_PROFILE)?;
        p.mode = RoutingMode::Global;
        p.nodes = serde_json::from_value(json!([
            {"tag":"corplink","server":"127.0.0.1","port":1080},
            {"tag":"proxy","server":"192.0.2.1","port":1080}
        ]))?;
        p.selected = Some("proxy".into());
        let connection = json!({"chain":["direct"]});
        let proxies = json!({"proxies":{}});
        for tun in [true, false] {
            p.tun = tun;
            let query = json!({"outlet":"proxy","rule_revision":p.rule_revision()?});
            let probe = rule_probe(&p, &proxies, "1", &connection, &query);
            if tun {
                assert_eq!(probe?.unwrap()["target"], "direct");
            } else {
                assert!(probe.is_err());
            }
        }
        Ok(())
    }
}

impl Controller {
    pub(crate) fn lookup_runtime(&self, input: &Value) -> Result<Value> {
        let host = input["host"].as_str().context("缺少查询地址")?;
        let network = input["network"].as_str().context("缺少连接协议")?;
        let mut reply = json!({});
        match self.connections() {
            Ok(rows) => reply["connection"] = json!(matching_connection(&rows, host, network)),
            Err(e) => reply["connection_error"] = json!(e.to_string()),
        }
        let probe = self.desktop_selections().and_then(|(snapshot, state, revision)| {
            rule_probe(&snapshot.profile, &state, &revision, &reply["connection"], input)
        });
        match probe {
            Ok(Some(selection)) => reply["probe"] = selection,
            Ok(None) => {}
            Err(e) => reply["error"] = json!(e.to_string()),
        }
        Ok(reply)
    }

    pub(crate) fn service_chains(&self) -> Result<Value> {
        let (snapshot, proxies, revision) = self.desktop_selections()?;
        let profile = &snapshot.profile;
        let aliases = profile.service_tags();
        let mut rows = serde_json::Map::new();
        for name in profile.service_names() {
            let Some(target) = profile.service_target(name, &aliases) else { continue };
            let entry = match outbound_chain(&proxies, target) {
                Ok(chain) => json!({"target":target,"chain":chain,"revision":revision}),
                Err(err) => json!({"error":err.to_string()}),
            };
            rows.insert(name.into(), entry);
        }
        Ok(Value::Object(rows))
    }
    fn desktop_selections(&self) -> Result<(Snapshot, Value, String)> {
        #[cfg(not(windows))]
        {
            let (snap, proxies, revision) = self.selection_context()?;
            Ok((snap, proxies, revision.to_string()))
        }
        #[cfg(windows)]
        {
            let mut reply: Value =
                serde_json::from_str(&self.platform_call("selection-context", &[])?)?;
            let snapshot =
                self.unresolved_snapshot(serde_json::from_value(reply["profile"].take())?)?;
            Ok((
                snapshot,
                reply["proxies"].take(),
                reply["revision"]
                    .as_str()
                    .context("缺少运行版本")?
                    .to_owned(),
            ))
        }
    }
    pub(crate) fn physical_interfaces(&self) -> Result<Vec<String>> {
        #[cfg(windows)]
        {
            Ok(serde_json::from_str(
                &self.platform_call("interfaces", &[])?,
            )?)
        }
        #[cfg(not(windows))]
        {
            let service = crate::desktop::command_input(
                Command::new("/usr/sbin/networksetup").arg("-listallhardwareports"),
                &[],
            )?;
            let primary = crate::platform::ipv6::primary_physical_interface().ok();
            let mut names: Vec<_> = service
                .lines()
                .filter_map(|line| line.strip_prefix("Device: "))
                .filter(|name| name.starts_with("en") && name[2..].parse::<u32>().is_ok())
                .map(str::to_owned)
                .collect();
            names.sort();
            names.dedup();
            if let Some(default) = primary {
                names.retain(|v| v != &default);
                names.insert(0, default);
            }
            Ok(names)
        }
    }
    pub(crate) fn desktop_outlet_probe(&self, action: &str, input: &Value) -> Result<Value> {
        if action == "exit-ip" && input["physical"] == true {
            let names = self.physical_interfaces()?;
            let iface = match input["interface"].as_str() {
                Some(requested) => names
                    .iter()
                    .find(|n| n.as_str() == requested)
                    .context("所选物理网卡已断开")?,
                None => names.first().context("没有可用的物理网卡")?,
            };
            let cfg = json!({"log":{"disabled":true},"dns":{"servers":[{"type":"hosts","tag":"echo","predefined":{"one.one.one.one":["1.1.1.1","2606:4700:4700::1111"]}}]},
                "route":{"default_domain_resolver":"echo"},"outbounds":[{"type":"direct","tag":"direct","bind_interface":iface}]});
            return Ok(json!({"interface":iface,"ip":trace(cfg,"direct")?}));
        }
        let (mut snapshot, state, revision) = self.desktop_selections()?;
        let service_target = input["service"].as_str().and_then(|name| {
            let aliases = snapshot.profile.service_tags();
            snapshot.profile.service_names().contains(&name).then_some(())?;
            snapshot.profile.service_target(name, &aliases).map(str::to_owned)
        });
        if snapshot.profile.service_groups.is_some() {
            snapshot.profile = snapshot.profile.with_services()?.into_owned();
        }
        let targets = snapshot.profile.exit_ip_targets();
        if action == "outlets" {
            let rows: Vec<_> = targets
                .iter()
                .map(|t| match outbound_chain(&state, t) {
                    Ok(chain) => json!({"target":t,"chain":chain}),
                    Err(e) => json!({"target":t,"error":e.to_string()}),
                })
                .collect();
            return Ok(json!({"revision":revision,"selections":rows}));
        }
        let target = input["target"].as_str().context("缺少所选出口")?;
        let node = input["node"].as_str().context("缺少节点")?;
        let chain = outbound_chain(&state, target)?;
        ensure!(
            input["revision"] == revision
                && if input["service"].is_null() {
                    targets.contains(&target)
                        || (action == "exit-ip" && input["rule_outlet"] == true && snapshot.profile.routes_to(target))
                } else {
                    service_target.as_deref() == Some(target)
                }
                && chain.last() == Some(&node)
                && (input["chain"].is_null() || input["chain"] == json!(chain)),
            "所选出口已改变，请刷新"
        );
        #[cfg(not(windows))]
        let snapshot = {
            let mut snap = snapshot;
            self.load_profile_passwords(&mut snap, Some(node))?;
            snap
        };
        let config = self.node_probe_config(snapshot, node)?;
        let result = if action == "service-latency" {
            let url = input["url"].as_str().context("缺少服务测速地址")?;
            Self::measure_latency(config, node, Some(url))?
        } else {
            json!({"node":node,"ip":trace(config, node)?})
        };
        let (_, latest, ver) = self.desktop_selections()?;
        ensure!(
            ver == revision && outbound_chain(&latest, target)? == chain,
            "所选出口已改变，请刷新"
        );
        Ok(result)
    }
    fn health_targets(&self, live: &Value, mode: crate::config::RoutingMode) -> Result<(Vec<Value>, Vec<Value>)> {
        let mut checks: crate::config::TunChecks = if live["tun_checks"].is_null() {
            Default::default()
        } else {
            serde_json::from_value(live["tun_checks"].clone())?
        };
        let mut rows = Vec::new();
        // 运行快照中的企业地址可能已经过期，读取失败不能回退到旧企业。
        checks.company_url = None;
        if mode.is_rule() {
            match self.company_probe_url() {
                Ok(url) => checks.company_url = url,
                Err(e) => rows.push(json!({"id":"company","result":{
                    "state":"failed","summary":format!("企业探测地址不可用：{e:#}")
                }})),
            }
        }
        let targets: Vec<_> = checks
            .targets(mode)
            .map(|(title, address)| {
                let id = match title {
                    "公司内网" => "company",
                    "国外" => "overseas",
                    "国内" => "domestic",
                    _ => "public",
                };
                json!({"id":id,"title":title,"address":address})
            })
            .collect();
        Ok((targets, rows))
    }

    pub(crate) fn desktop_health(&self) -> Result<Value> {
        let live = self.status()?;
        ensure!(live["ready"] == true, "请先启动本地代理");
        let mode = serde_json::from_value(live["mode"].clone())?;
        let (targets, mut rows) = self.health_targets(&live, mode)?;
        let port = live["mixed_port"].as_u64().context("缺少已生效的端口")?;
        #[cfg(not(windows))]
        {
            let inlet = if live["tun"] == true {
                json!({"tun":{}})
            } else {
                json!({"mixed":{"_0":port}})
            };
            let tool = std::env::current_exe()?.with_file_name("wayloom-health");
            let plan = json!({"targets":targets,"inlet":inlet,"mode":mode,"corplink":live["corplink_nodes"]});
            let data = crate::desktop::command_input(
                &mut Command::new(tool),
                &serde_json::to_vec(&plan)?,
            )?;
            for line in data.lines() {
                rows.push(serde_json::from_str(line)?);
            }
        }
        #[cfg(windows)]
        {
            for target in targets {
                let url = target["address"].as_str().context("缺少探测地址")?;
                crate::validate_latency_url(url)?;
                let inlet = if target["id"] == "public" {
                    "direct".to_owned()
                } else if live["tun"] == true {
                    "tun".to_owned()
                } else {
                    port.to_string()
                };
                let result = match self.website_latency(&inlet, url) {
                    Ok(v) => {
                        let status = v["transfer"]["status"]
                            .as_u64()
                            .context("缺少 HTTP 响应码")?;
                        let timing = if v["reused"] == true {
                            "复用连接"
                        } else {
                            "含建连"
                        };
                        json!({"state":if (200..400).contains(&status) { "passed" } else { "warning" },
                            "summary":format!("HTTP {status} · {} ms（{timing}）", v["delay_ms"])})
                    }
                    Err(e) => json!({"state":"failed","summary":format!("网站探测失败：{e:#}")}),
                };
                rows.push(json!({"id":target["id"],"result":result}));
            }
        }
        Ok(Value::Array(rows))
    }
}
