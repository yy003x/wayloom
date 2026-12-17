use crate::{
    Controller,
    desktop::{command_input, curl},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::process::Command;

impl Controller {
    pub(crate) fn corplink(&self, action: &str, request: &Value) -> Result<Value> {
        if action == "corp-probe" {
            let url = request["url"].as_str().context("请输入内网站点地址")?;
            crate::validate_latency_url(url)?;
            let input = format!("url = {}\n", serde_json::to_string(url)?);
            let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
            let code = command_input(
                Command::new(curl()?).args([
                    "-q",
                    "-sS",
                    "--globoff",
                    "--head",
                    "--noproxy",
                    "",
                    "--proxy",
                    "socks5h://127.0.0.1:1080",
                    "--max-time",
                    "15",
                    "-o",
                    null,
                    "-w",
                    "%{response_code}",
                    "-K",
                    "-",
                ]),
                input.as_bytes(),
            )?;
            ensure!(
                (200..400).contains(&code.parse::<u16>()?),
                "内网探测返回 HTTP {code}"
            );
            return Ok(json!(format!("HTTP {code}")));
        }
        if action == "corp-stop" {
            return Ok(json!(self.corp_platform("stop", "", request)?));
        }
        let status = self.corp_platform("status", "", &json!({}))?;
        let mut state: Value = serde_json::from_str(&status)?;
        let normalized = match state["auth"].as_str().unwrap_or("") {
            "ready" => "ready",
            "pending" => "pending",
            "failed" => "failed",
            "connecting" => "connecting",
            "" | "stopped" if state["configured"] == false => "unconfigured",
            "" | "stopped" => "stopped",
            other => bail!("未知的飞连状态 {other}"),
        };
        state["state"] = json!(normalized);
        if action == "corp-status" {
            return Ok(state);
        }
        if action == "corp-authorize" {
            ensure!(
                normalized == "pending" && state["method"] == "tps",
                "当前没有等待本人确认的授权"
            );
            return Ok(json!(self.corp_platform("authorize", "", request)?));
        }
        let setup = action == "corp-reconfigure" || state["configured"] != true;
        let (command, fields) = if setup {
            let company = request["company"].as_str().unwrap_or("").trim();
            ensure!(
                !company.is_empty() && !company.contains(['\r', '\n']),
                "请输入一行企业识别码"
            );
            let method = request["method"].as_str().unwrap_or("tps");
            ensure!(matches!(method, "password" | "tps"), "未知的授权方式");
            let username = request["username"].as_str().unwrap_or("").trim();
            let password = request["password"].as_str().unwrap_or("");
            if method == "password" {
                ensure!(
                    !username.is_empty() && !password.is_empty(),
                    "请输入企业账号和密码"
                );
            }
            (
                if state["configured"] == true {
                    "reconfigure"
                } else {
                    "init"
                },
                json!({"company":company,"method":method,"username":username,"password":password}),
            )
        } else {
            (
                "start",
                json!({"company":state["company"],"method":state["method"],"username":"","password":""}),
            )
        };
        self.corp_platform(command, fields["method"].as_str().unwrap_or("tps"), &fields)?;
        self.corplink("corp-status", &Value::Null)
    }

    fn corp_platform(&self, op: &str, method: &str, fields: &Value) -> Result<String> {
        #[cfg(windows)]
        {
            let _ = method;
            self.platform_call(
                match op {
                    "init" | "start" => "corp-start",
                    "reconfigure" => "corp-reconfigure",
                    "stop" => "corp-stop",
                    "authorize" => "corp-authorize",
                    _ => "corp-status",
                },
                &serde_json::to_vec(fields)?,
            )
        }
        #[cfg(not(windows))]
        {
            if op == "authorize" {
                command_input(
                    Command::new("/usr/bin/open").arg("http://127.0.0.1:18080/"),
                    &[],
                )?;
                return Ok("已打开本人授权页".into());
            }
            let exe = std::env::current_exe()?;
            let bundle = exe
                .parent()
                .and_then(|p| p.parent())
                .context("缺少 App 资源目录")?;
            let script = bundle.join("Resources/corplink/scripts/corplink/stack.sh");
            ensure!(script.is_file(), "此构建缺少飞连运行资源");
            let mut cmd = Command::new("/bin/bash");
            cmd.arg(script).arg(op);
            let mut input = String::new();
            if op == "init" || op == "reconfigure" {
                cmd.arg(method);
                input = format!(
                    "{}\n",
                    fields["company"].as_str().context("缺少企业识别码")?
                );
                if method == "password" {
                    input += &json!({"username":fields["username"],"password":fields["password"]})
                        .to_string();
                }
            }
            command_input(&mut cmd, input.as_bytes())
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CorpRules {
    #[serde(default)]
    domain: Vec<String>,
    domain_suffix: Vec<String>,
    ip_cidr: Vec<String>,
    #[serde(default)]
    direct_domain_suffix: Vec<String>,
}

impl CorpRules {
    fn route_pair(self, tag: Option<String>) -> [crate::config::Rule; 2] {
        use crate::config::Rule;
        let tcp = Rule {
            label: tag
                .as_ref()
                .map_or_else(|| "飞连内网".into(), |v| format!("公司内网 · {v}")),
            no_resolve: tag.as_ref().map(|_| true),
            corplink_rules_tag: tag,
            domain: self.domain,
            domain_suffix: self.domain_suffix,
            ip_cidr: self.ip_cidr,
            network: Some("tcp".into()),
            outbound: "corplink".into(),
            ..Rule::default()
        };
        let udp = Rule {
            network: Some("udp".into()),
            action: Some("reject".into()),
            outbound: String::new(),
            ..tcp.clone()
        };
        [tcp, udp]
    }
}

impl crate::Profile {
    fn ensure_corp_node(&mut self) -> Result<()> {
        if let Some(node) = self.nodes.iter().find(|n| n.tag == "corplink") {
            ensure!(node.is_corplink(), "同名节点指向其他端点，请先核对");
        } else {
            self.nodes.push(serde_json::from_value(
                json!({"tag":"corplink","label":"飞连内网","server":"127.0.0.1","port":1080}),
            )?);
        }
        Ok(())
    }

    pub(crate) fn import_corp_rules(&mut self, tag: String, mut rules: CorpRules) -> Result<()> {
        // 仅替换先前导入的规则。手动规则保留原顺序，同名标签也不能作为归属依据。
        self.local_rules.retain(|r| r.corplink_rules_tag.is_none());
        let direct = std::mem::take(&mut rules.direct_domain_suffix);
        if !rules.domain.is_empty() || !rules.domain_suffix.is_empty() || !rules.ip_cidr.is_empty() {
            self.ensure_corp_node()?;
            self.local_rules.extend(rules.route_pair(Some(tag.clone())));
        }
        if !direct.is_empty() {
            self.local_rules.push(crate::config::Rule {
                label: format!("公司直连 · {tag}"),
                corplink_rules_tag: Some(tag),
                domain_suffix: direct,
                outbound: "direct".into(),
                ..Default::default()
            });
        }
        self.validate()
    }

    pub(crate) fn add_corp_routes(&mut self, domains: &str, cidrs: &str) -> Result<()> {
        use crate::config::Rule;
        fn values(text: &str) -> Vec<String> {
            let mut result: Vec<_> = text
                .split(|c: char| c.is_whitespace() || c == ',' || c == '，')
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
                .collect();
            result.sort();
            result.dedup();
            result
        }
        let suffixes = values(domains);
        let networks = values(cidrs);
        ensure!(
            !suffixes.is_empty() || !networks.is_empty(),
            "请填写公司域名或网段"
        );
        self.ensure_corp_node()?;
        let rules = CorpRules {
            domain: Vec::new(),
            domain_suffix: suffixes,
            ip_cidr: networks,
            direct_domain_suffix: Vec::new(),
        };
        for rule in rules.route_pair(None) {
            if !self.local_rules.iter().any(|r| {
                Rule {
                    label: rule.label.clone(),
                    ..r.clone()
                } == rule
            }) {
                self.local_rules.insert(0, rule);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Profile, edit::PanelEdit};

    fn import(profile: &Profile, tag: &str, cidr: &str) -> Result<Profile> {
        let edit: PanelEdit = serde_json::from_value(json!({"import_corp_rules":{
            "tag": tag, "rules": {"domain":["vpn.example.test"],"domain_suffix":["corp.example"],
                "ip_cidr":[cidr],"direct_domain_suffix":["example.test"]}
        }}))?;
        edit.merge(&serde_json::to_string(profile)?)
    }

    #[test]
    fn tagged_import_only_replaces_managed_rules() -> Result<()> {
        let mut p: Profile =
            serde_json::from_str(include_str!("../../config/sing-box/profile.default.json"))?;
        p.add_corp_routes("personal.example", "")?;
        let manual = p.local_rules.clone();
        let first = import(&p, "internal-rules-v1.0.0", "192.0.2.0/24")?;
        let same = import(&first, "internal-rules-v1.0.0", "192.0.2.0/24")?;
        assert!(first.local_rules == same.local_rules);
        let next = import(&same, "internal-rules-v1.1.0", "198.51.100.0/24")?;
        assert!(next.local_rules[..manual.len()] == manual);
        let managed = &next.local_rules[manual.len()..];
        assert_eq!(managed.len(), 3);
        for rule in managed {
            assert_eq!(
                rule.corplink_rules_tag.as_deref(),
                Some("internal-rules-v1.1.0")
            );
        }
        assert_eq!(managed[0].outbound, "corplink");
        assert_eq!(managed[0].domain, ["vpn.example.test"]);
        assert_eq!(managed[0].ip_cidr, ["198.51.100.0/24"]);
        assert_eq!(managed[1].action.as_deref(), Some("reject"));
        assert_eq!(managed[2].outbound, "direct");
        assert_eq!(managed[2].domain_suffix, ["example.test"]);
        assert!(import(&next, "internal-rules-v1.2.0", "invalid").is_err());
        Ok(())
    }
}
