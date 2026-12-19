use crate::{
    Controller,
    desktop::{command_input, curl},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::process::Command;

const CORP_FILE: &str = "corplink-rules.json";

fn corp_phase(state: &Value) -> Result<&'static str> {
    // macOS 可以单独运行 Colima；Windows 的专用 QEMU 虚拟机本身就是飞连运行环境。
    let running = match state["container"].as_str() {
        Some(container) => matches!(container, "running" | "restarting"),
        None => state["vm"] == "Running",
    };
    Ok(match state["auth"].as_str().unwrap_or("") {
        "ready" => "ready",
        "pending" => "pending",
        "failed" => "failed",
        "connecting" => "connecting",
        "" | "stopped" if running => "connecting",
        "" | "stopped" if state["configured"] == false => "unconfigured",
        "" | "stopped" => "stopped",
        other => bail!("未知的飞连状态 {other}"),
    })
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct CorpEdit {
    base: String,
    text: String,
}

impl Controller {
    pub(crate) fn corp_path(&self) -> std::path::PathBuf {
        self.profile_location().with_file_name(CORP_FILE)
    }

    fn read_corp_text(path: &std::path::Path) -> Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn overlay_corp(p: &mut crate::Profile, path: &std::path::Path) -> Result<()> {
        if let Some(text) = Self::read_corp_text(path)? {
            p.set_corp_rules(
                CORP_FILE.into(),
                CorpRules::parse(&text).context("读取 corplink-rules.json 失败")?,
            )?;
        }
        Ok(())
    }

    pub(crate) fn corp_document(&self) -> Result<Value> {
        let path = self.corp_path();
        let stored = Self::read_corp_text(&path)?;
        let exists = stored.is_some();
        let text = match stored {
            Some(text) => text,
            None => CorpRules::from_legacy(&self.profile()?)?.file_text()?,
        };
        let issue = CorpRules::parse(&text).err().map(|e| e.to_string());
        Ok(
            json!({"text":text,"base":crate::profile_revision(&text),"path":path,"exists":exists,"issue":issue}),
        )
    }

    // 调用方持有平台配置锁。先落盘等价清单，再移除旧副本，中断后可继续迁移。
    pub fn initialize_corp_document(&self) -> Result<Value> {
        let files = self.stored_files()?;
        let mut doc = self.corp_document()?;
        let profile = files.profile()?;
        if doc["exists"] == false {
            let text = doc["text"].as_str().context("缺少内网规则正文")?;
            CorpRules::parse(text)?;
            crate::private_write(&self.corp_path(), text.as_bytes())?;
            doc["exists"] = json!(true);
        }
        if !profile.routes.internal.is_empty() {
            let old = CorpRules::from_legacy(&profile)?;
            if CorpRules::parse(doc["text"].as_str().unwrap())
                .ok()
                .as_ref()
                != Some(&old)
            {
                doc["pending_migration"] = json!(true);
                return Ok(doc);
            }
            let mut personal = profile;
            personal.routes.internal.clear();
            self.replace_files(&files, &self.files_for(&personal, &files)?)?;
        }
        Ok(doc)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn prepare_corp_edit(
        &self,
        edit: CorpEdit,
    ) -> Result<(crate::Profile, String, bool)> {
        self.prepare_corp_edit_from(edit, self.profile()?)
    }

    pub(crate) fn prepare_corp_edit_from(
        &self, edit: CorpEdit, mut profile: crate::Profile,
    ) -> Result<(crate::Profile, String, bool)> {
        ensure!(
            self.corp_document()?["base"] == edit.base,
            "内网规则已改变，请重新读取并合并编辑"
        );
        let rules = CorpRules::parse(&edit.text)?;
        let text = rules.file_text()?;
        let migrate = !profile.routes.internal.is_empty();
        let nodes_before = profile.nodes.len();
        profile.import_corp_rules(CORP_FILE.into(), rules)?;
        let update_profile = migrate || nodes_before != profile.nodes.len();
        Ok((profile, text, update_profile))
    }

    pub(crate) fn separate_profile_bytes(p: &crate::Profile) -> Result<Vec<u8>> {
        let mut data = serde_json::to_value(p)?;
        data.as_object_mut().unwrap().remove("internal_rules");
        Ok(serde_json::to_vec_pretty(&data)?)
    }
}

impl Controller {
    pub(crate) fn corplink(&self, action: &str, request: &Value) -> Result<Value> {
        #[cfg(not(windows))]
        crate::desktop::operation_phase("正在检查飞连运行环境")?;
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
        if matches!(action, "corp-stop" | "corp-force-stop") {
            return Ok(json!(self.corp_platform(
                if action == "corp-stop" {
                    "stop"
                } else {
                    "force-stop"
                },
                "",
                request
            )?));
        }
        let status = self.corp_platform("status", "", &json!({}))?;
        let mut state: Value = serde_json::from_str(&status)?;
        let normalized = corp_phase(&state)?;
        let can_start = matches!(normalized, "stopped" | "unconfigured");
        state["state"] = json!(normalized);
        state["can_start"] = json!(can_start);
        if action == "corp-status" || (action == "corp-start" && !can_start) {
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
                    "force-stop" => "corp-force-stop",
                    "authorize" => "corp-authorize",
                    _ => "corp-status",
                },
                &serde_json::to_vec(fields)?,
            )
        }
        #[cfg(not(windows))]
        {
            Self::mac_corp_command(op, method, fields)
        }
    }

    #[cfg(not(windows))]
    pub fn force_stop_corplink() -> Result<String> {
        Self::mac_corp_command("force-stop", "", &Value::Null)
    }

    #[cfg(not(windows))]
    fn mac_corp_command(op: &str, method: &str, fields: &Value) -> Result<String> {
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

#[derive(Clone, Default, PartialEq, serde::Deserialize, serde::Serialize)]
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
    const MAX_BYTES: usize = 256 * 1024;

    fn file_text(&self) -> Result<String> {
        let text = serde_json::to_string_pretty(self)?;
        if text.len() <= Self::MAX_BYTES {
            return Ok(text);
        }
        let compact = serde_json::to_string(self)?;
        ensure!(compact.len() <= Self::MAX_BYTES, "内网规则文件超过 256 KiB");
        Ok(compact)
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        ensure!(text.len() <= Self::MAX_BYTES, "内网规则文件超过 256 KiB");
        let rules: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        for name in rules
            .domain
            .iter()
            .chain(&rules.domain_suffix)
            .chain(&rules.direct_domain_suffix)
        {
            ensure!(
                crate::config::domain(name.trim_start_matches('.')),
                "无效的内网规则域名：{name}"
            );
        }
        for cidr in &rules.ip_cidr {
            ensure!(
                cidr.parse::<ipnet::IpNet>().is_ok(),
                "无效的内网规则 CIDR：{cidr}"
            );
        }
        Ok(rules)
    }

    fn from_legacy(profile: &crate::Profile) -> Result<Self> {
        let mut rules = Self::default();
        for r in &profile.routes.internal {
            if r.outbound == "corplink" && r.network.as_deref() == Some("tcp") {
                rules.domain.extend(r.domain.clone());
                rules.domain_suffix.extend(r.domain_suffix.clone());
                rules.ip_cidr.extend(r.ip_cidr.clone());
            } else if r.outbound == "direct" {
                rules.direct_domain_suffix.extend(r.domain_suffix.clone());
            }
        }
        // 仅迁移能等价还原的旧规则，避免丢失额外动作或改变匹配顺序。
        let mut rebuilt = profile.clone();
        rebuilt.set_corp_rules(CORP_FILE.to_owned(), rules.clone())?;
        let semantic = |r: &crate::config::Rule| crate::config::Rule {
            label: String::new(),
            corplink_rules_tag: None,
            ..r.with_implicit_route()
        };
        ensure!(
            rebuilt.routes.internal.iter().map(semantic).eq(profile
                .routes
                .internal
                .iter()
                .map(semantic)),
            "旧内网规则包含无法等价迁移的自定义动作，请先核对 profile.json 的 internal_rules"
        );
        Ok(rules)
    }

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
    pub(crate) fn copy_corp_rule(&mut self, field: &str, value: String) -> Result<()> {
        let mut rules = CorpRules::default();
        match field {
            "domain" => rules.domain.push(value),
            "domain_suffix" => rules.domain_suffix.push(value),
            "ip_cidr" => rules.ip_cidr.push(value),
            "direct_domain_suffix" => rules.direct_domain_suffix.push(value),
            _ => bail!("未知规则字段"),
        }
        let mut copy = self.clone();
        copy.import_corp_rules(CORP_FILE.into(), rules)?;
        for mut r in copy.routes.internal.into_iter().rev() {
            if r.outbound == "corplink" {
                self.ensure_corp_node()?;
            }
            r.corplink_rules_tag = None;
            r.label = "个人飞连规则".into();
            if !self.routes.personal.contains(&r) {
                self.routes.personal.insert(0, r);
            }
        }
        self.validate()
    }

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

    pub(crate) fn import_corp_rules(&mut self, tag: String, rules: CorpRules) -> Result<()> {
        self.set_corp_rules(tag, rules)?;
        self.validate()
    }

    fn set_corp_rules(&mut self, tag: String, mut rules: CorpRules) -> Result<()> {
        // 仅替换先前导入的规则。手动规则保留原顺序，同名标签也不能作为归属依据。
        self.routes.internal.clear();
        let direct = std::mem::take(&mut rules.direct_domain_suffix);
        if !rules.domain.is_empty() || !rules.domain_suffix.is_empty() || !rules.ip_cidr.is_empty()
        {
            self.ensure_corp_node()?;
            self.routes
                .internal
                .extend(rules.route_pair(Some(tag.clone())));
        }
        if !direct.is_empty() {
            self.routes.internal.push(crate::config::Rule {
                label: format!("公司直连 · {tag}"),
                corplink_rules_tag: Some(tag),
                domain_suffix: direct,
                outbound: "direct".into(),
                ..Default::default()
            });
        }
        Ok(())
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
            if !self.routes.personal.iter().any(|r| {
                Rule {
                    label: rule.label.clone(),
                    ..r.clone()
                } == rule
            }) {
                self.routes.personal.insert(0, rule);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Profile, edit::PanelEdit};

    #[test]
    fn corp_phase_distinguishes_a_running_vm_from_a_running_client() -> Result<()> {
        let mut state = json!({"configured":true,"vm":"Running","container":"exited","auth":""});
        assert_eq!(corp_phase(&state)?, "stopped");
        state["container"] = json!("restarting");
        assert_eq!(corp_phase(&state)?, "connecting");
        state["container"] = json!("running");
        for phase in ["connecting", "pending", "ready", "failed"] {
            state["auth"] = json!(phase);
            assert_eq!(corp_phase(&state)?, phase);
        }
        let windows = json!({"vm":"Running","configured":true,"auth":"stopped"});
        assert_eq!(corp_phase(&windows)?, "connecting");
        assert_eq!(
            corp_phase(&json!({"configured":false,"vm":"Stopped","auth":"stopped"}))?,
            "unconfigured"
        );
        Ok(())
    }

    fn import(profile: &Profile, tag: &str, cidr: &str) -> Result<Profile> {
        let edit: PanelEdit = serde_json::from_value(json!({"import_corp_rules":{
            "tag": tag, "rules": {"domain":["vpn.example.test"],"domain_suffix":["corp.example"],
                "ip_cidr":[cidr],"direct_domain_suffix":["example.test"]}
        }}))?;
        edit.merge(&serde_json::to_string(profile)?)
    }

    #[test]
    fn compact_corp_file_can_be_saved_and_read_at_the_size_limit() -> Result<()> {
        let rules = CorpRules {
            domain: vec!["a.co".into(); 24_000],
            ..Default::default()
        };
        let input = serde_json::to_string(&rules)?;
        assert!(serde_json::to_string_pretty(&rules)?.len() > CorpRules::MAX_BYTES);
        let stored = CorpRules::parse(&input)?.file_text()?;
        assert!(stored.len() <= CorpRules::MAX_BYTES && CorpRules::parse(&stored)? == rules);
        let too_large = CorpRules {
            domain: vec!["a.co".into(); 40_000],
            ..Default::default()
        };
        assert!(too_large.file_text().is_err());
        Ok(())
    }

    #[test]
    fn legacy_explicit_route_migrates_but_a_changed_reject_does_not() -> Result<()> {
        let mut profile = import(
            &serde_json::from_str(crate::config::DEFAULT_PROFILE)?,
            "legacy",
            "192.0.2.0/24",
        )?;
        let original = CorpRules::from_legacy(&profile)?;
        for rule in &mut profile.routes.internal {
            if rule.action.is_none() {
                rule.action = Some("route".into());
            }
        }
        assert!(CorpRules::from_legacy(&profile)? == original);
        profile.routes.internal[1].action = Some("route".into());
        assert!(CorpRules::from_legacy(&profile).is_err());
        Ok(())
    }

    #[test]
    fn tagged_import_only_replaces_managed_rules() -> Result<()> {
        let mut p: Profile =
            serde_json::from_str(include_str!("../../config/sing-box/profile.default.json"))?;
        p.add_corp_routes("personal.example", "")?;
        let manual = p.routes.personal.clone();
        let first = import(&p, "internal-rules-v1.0.0", "192.0.2.0/24")?;
        let same = import(&first, "internal-rules-v1.0.0", "192.0.2.0/24")?;
        assert!(first.routes.internal == same.routes.internal);
        let next = import(&same, "internal-rules-v1.1.0", "198.51.100.0/24")?;
        assert!(next.routes.personal == manual);
        let managed = &next.routes.internal;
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
