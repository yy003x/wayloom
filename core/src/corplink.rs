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

impl crate::Profile {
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
        if let Some(node) = self.nodes.iter().find(|n| n.tag == "corplink") {
            ensure!(node.is_corplink(), "同名节点指向其他端点，请先核对");
        } else {
            self.nodes.push(serde_json::from_value(
                json!({"tag":"corplink","label":"飞连内网","server":"127.0.0.1","port":1080}),
            )?);
        }
        let tcp = Rule {
            label: "飞连内网".into(),
            domain_suffix: suffixes,
            ip_cidr: networks,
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
        for rule in [tcp, udp] {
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
