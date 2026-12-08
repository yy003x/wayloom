mod clash;
use crate::{
    ApplyMode, Change, Controller, Profile,
    config::{EXAMPLE, Rule},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub updated: u64,
    pub nodes: Vec<String>,
    pub groups: Vec<String>,
    #[serde(default)]
    pub separate_local_rules: bool,
    #[serde(default)]
    pub template: Template,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    pub data: String,
    pub url: Option<String>,
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub credentials: BTreeMap<String, String>,
    #[serde(default)]
    pub keep_local: Option<Vec<String>>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub template: Template,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Template {
    #[default]
    Original,
    Basic,
    China,
}

pub fn template_rules(p: &mut Profile, policy: Template) -> Result<()> {
    template_draft(p, policy)?;
    ensure!(p.selected.is_some(), "请先添加一个节点");
    Ok(())
}

pub fn template_draft(p: &mut Profile, policy: Template) -> Result<()> {
    ensure!(policy != Template::Original, "请选择分流模板");
    if p.selected.as_deref().is_none_or(|t| t == "direct") {
        p.selected = p
            .groups
            .first()
            .map(|g| g.tag.clone())
            .or_else(|| p.nodes.first().map(|n| n.tag.clone()));
    }
    p.rules = vec![
        Rule {
            label: "局域网".into(),
            domain: vec!["localhost".into()],
            domain_suffix: vec!["local".into(), "home.arpa".into()],
            outbound: "direct".into(),
            ..Rule::default()
        },
        Rule {
            label: "局域网".into(),
            ip_cidr: [
                "127.0.0.0/8",
                "10.0.0.0/8",
                "172.16.0.0/12",
                "192.168.0.0/16",
                "169.254.0.0/16",
                "::1/128",
                "fc00::/7",
                "fe80::/10",
            ]
            .map(String::from)
            .into(),
            outbound: "direct".into(),
            ..Rule::default()
        },
    ];
    if policy == Template::China {
        p.rules.push(Rule {
            label: "中国大陆直连".into(),
            rule_set: vec!["geosite-builtin-cn".into(), "geoip-builtin-cn".into()],
            outbound: "direct".into(),
            ..Rule::default()
        });
    }
    p.fallback = "selected".into();
    Ok(())
}

struct Candidate {
    profile: Profile,
    issues: Vec<String>,
    format: &'static str,
    base: String,
    legacy_rules: Vec<Value>,
    missing: Vec<Value>,
    supplied: usize,
}

impl Controller {
    pub fn subscription_url(
        &self,
        expected: Option<&str>,
        supplied: Option<&str>,
    ) -> Result<String> {
        let source = self.profile()?.subscription.context("尚未保存订阅")?;
        ensure!(
            expected.is_none_or(|id| id == source.id),
            "订阅来源已更改，请重新下载"
        );
        let url = supplied
            .or(source.url.as_deref())
            .context("请在「订阅管理」补填原 HTTPS 订阅地址")?;
        ensure!(
            valid_url(url) && format!("{:x}", Sha256::digest(url.as_bytes())) == source.id,
            "订阅地址与当前来源不匹配，请确认原地址或选择更换订阅"
        );
        Ok(url.to_owned())
    }

    fn import_candidate(&self, req: &ImportRequest) -> Result<Candidate> {
        ensure!(req.data.len() <= 4 << 20, "导入文件超过 4 MiB");
        let text = self.profile_text()?;
        let base = format!("{:x}", Sha256::digest(text.as_bytes()));
        ensure!(
            req.base.as_ref().is_none_or(|expected| expected == &base),
            "本地配置已变化，请重新预览"
        );
        let current: Profile = serde_json::from_str(&text)?;
        let mut issues = Vec::new();
        let doc: Value =
            serde_yaml_ng::from_str(req.data.trim_start_matches('\u{feff}')).map_err(|e| {
                anyhow::anyhow!(
                    "配置语法错误，第 {} 行",
                    e.location().map(|l| l.line()).unwrap_or(1)
                )
            })?;
        let native = doc.get("nodes").is_some() && doc.get("final").is_some();
        let was_nodes_only = !native
            && doc
                .get("rules")
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty));
        let policy = if req.refresh {
            let source = current.subscription.as_ref().context("尚未保存订阅")?;
            ensure!(
                req.source_id.as_ref() == Some(&source.id)
                    && req.url.as_ref().is_none_or(|url| valid_url(url)
                        && format!("{:x}", Sha256::digest(url.as_bytes())) == source.id),
                "订阅来源已更改，请重新下载"
            );
            source.template
        } else {
            req.template
        };
        let mut p = if native {
            serde_json::from_value::<Profile>(doc)
                .map_err(|_| anyhow::anyhow!("Wayloom 配置字段无效"))?
        } else {
            clash::convert(&doc, policy == Template::Original, &mut issues)?
        };
        p.subscription = None;
        if req.url.is_some() || req.refresh {
            // 订阅作者的优先规则属于基础规则，随该来源一起替换。
            p.local_rules.append(&mut p.rules);
            p.rules = std::mem::take(&mut p.local_rules);
        }
        if policy != Template::Original || was_nodes_only {
            let policy = if policy == Template::Original {
                Template::Basic
            } else {
                policy
            };
            if let Err(e) = template_rules(&mut p, policy) {
                issues.push(e.to_string());
            }
        }
        p.tun = current.tun;
        p.system_proxy = current.system_proxy;
        p.mixed_port = current.mixed_port;
        p.api_port = current.api_port;
        p.dns = current.dns.clone();
        p.real_ip_domains.clone_from(&current.real_ip_domains);
        p.tun_checks = current.tun_checks.clone();
        let mut legacy_rules = Vec::new();
        let mut personal = Vec::new();
        for rule in &current.local_rules {
            if current
                .subscription
                .as_ref()
                .is_some_and(|s| !s.separate_local_rules)
            {
                let key = format!("{:x}", Sha256::digest(serde_json::to_vec(rule)?));
                legacy_rules.push(json!({"id":key,"rule":rule}));
                if !req.keep_local.as_ref().is_some_and(|v| v.contains(&key)) {
                    continue;
                }
            }
            personal.push(rule);
        }
        if !legacy_rules.is_empty() && req.keep_local.is_none() {
            issues.push("旧订阅未记录个人规则来源，请选择需要保留的规则后重新预览".into());
        }
        for &rule in personal.iter().rev() {
            if !p.local_rules.contains(rule) {
                p.local_rules.insert(0, rule.clone());
            }
        }
        let upstream_nodes = p.nodes.iter().map(|n| n.tag.clone()).collect();
        let upstream_groups = p.groups.iter().map(|g| g.tag.clone()).collect();
        if !req.refresh {
            // 用户的个人规则可能早于订阅创建，例如专用的飞连出口。只携带它们引用的本地节点和组。
            let mut refs: Vec<_> = personal.iter().map(|r| r.outbound.as_str()).collect();
            let mut seen = HashSet::new();
            while let Some(tag) = refs.pop() {
                if !seen.insert(tag) {
                    continue;
                }
                if current
                    .subscription
                    .as_ref()
                    .is_some_and(|s| s.nodes.iter().chain(&s.groups).any(|t| t == tag))
                {
                    continue;
                }
                if let Some(node) = current.nodes.iter().find(|n| n.tag == tag) {
                    if let Some(incoming) = p.nodes.iter().find(|n| n.tag == tag) {
                        if incoming.endpoint_key()? != node.endpoint_key()? {
                            issues.push(format!("个人规则引用的节点 {tag} 与导入端点冲突"));
                        }
                    } else {
                        p.nodes.push(node.clone());
                    }
                }
                if let Some(group) = current.groups.iter().find(|g| g.tag == tag) {
                    if let Some(incoming) = p.groups.iter().find(|g| g.tag == tag) {
                        if incoming.outbounds != group.outbounds {
                            issues.push(format!("个人规则引用的出口组 {tag} 与导入成员冲突"));
                        }
                    } else {
                        p.groups.push(group.clone());
                    }
                    refs.extend(group.outbounds.iter().map(String::as_str));
                }
            }
        }
        if req.refresh {
            let source = current.subscription.as_ref().context("尚未保存订阅")?;
            for n in current
                .nodes
                .iter()
                .filter(|n| !source.nodes.contains(&n.tag))
            {
                if p.nodes.iter().any(|v| v.tag == n.tag) {
                    issues.push(format!("本地节点 {} 与订阅重名", n.tag));
                } else {
                    p.nodes.push(n.clone());
                }
            }
            for g in &current.groups {
                if !source.groups.contains(&g.tag) {
                    p.groups.push(g.clone());
                } else if let Some(new) = p
                    .groups
                    .iter_mut()
                    .find(|v| v.tag == g.tag && v.outbounds.contains(&g.selected))
                {
                    new.selected = g.selected.clone();
                }
            }
            p.mode = current.mode;
            if let Some(t) = &current.selected
                && (t == "direct"
                    || p.nodes.iter().any(|n| &n.tag == t)
                    || p.groups.iter().any(|g| &g.tag == t))
            {
                p.selected = Some(t.clone());
            }
        }
        let id = if let Some(url) = &req.url {
            ensure!(valid_url(url), "订阅地址必须使用 HTTPS");
            Some(format!("{:x}", Sha256::digest(url.as_bytes())))
        } else if req.refresh {
            current.subscription.as_ref().map(|s| s.id.clone())
        } else {
            None
        };
        if let Some(id) = id {
            p.subscription = Some(Subscription {
                id,
                url: req
                    .url
                    .clone()
                    .or_else(|| current.subscription.as_ref()?.url.clone()),
                updated: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
                nodes: upstream_nodes,
                groups: upstream_groups,
                separate_local_rules: true,
                template: policy,
            });
        }
        if let Err(e) = p.validate() {
            issues.push(e.to_string());
        }
        let existing: BTreeMap<_, _> = current.nodes.iter().map(|n| (n.tag.as_str(), n)).collect();
        let mut missing = Vec::new();
        let mut supplied = 0;
        for n in &mut p.nodes {
            n.credential = None;
            if !n.requires_secret() || n.password.as_ref().is_some_and(|v| !v.is_empty()) {
                continue;
            }
            let account = n.endpoint_key()?;
            // 只有端点、协议和认证身份完全相同时才可沿用个人配置中的密码。
            if let Some(previous) = existing.get(n.tag.as_str())
                && previous.endpoint_key()? == account
                && let Some(value) = previous.password.as_ref().filter(|v| !v.is_empty())
            {
                n.password = Some(value.clone());
            } else if let Some(value) = req.credentials.get(&account).filter(|v| !v.is_empty()) {
                n.password = Some(value.clone());
                supplied += 1;
            } else {
                missing.push(
                    json!({"tag":n.tag,"server":n.server,"port":n.port,"username":n.username,
                    "account":account,"protocol":n.protocol}),
                );
            }
        }
        if !missing.is_empty() {
            issues.push("请补全以下端点的密码或 UUID 后重新预览".into());
        }
        Ok(Candidate {
            profile: p,
            issues,
            format: if native { "Wayloom JSON" } else { "Clash YAML" },
            base,
            legacy_rules,
            missing,
            supplied,
        })
    }

    pub fn preview_import(&self, req: &ImportRequest) -> Result<Value> {
        let mut c = self.import_candidate(req)?;
        if c.issues.is_empty()
            && let Err(e) = self
                .snapshot(c.profile.clone())
                .and_then(|s| self.check_snapshot(&s))
        {
            c.issues.push(format!("内核校验失败：{e}"));
        }
        let label = |tag: &str| {
            c.profile
                .nodes
                .iter()
                .find(|n| n.tag == tag)
                .map(|n| &n.label)
                .or_else(|| {
                    c.profile
                        .groups
                        .iter()
                        .find(|g| g.tag == tag)
                        .map(|g| &g.label)
                })
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| tag.to_owned())
        };
        Ok(
            json!({"format":c.format,"base":c.base,"nodes":c.profile.nodes.len(),"groups":c.profile.groups.len(),"rules":c.profile.rules.len(),"local_rules":c.profile.local_rules.len(),"fallback":label(&c.profile.fallback),"names":c.profile.nodes.iter().take(12).map(|n|label(&n.tag)).collect::<Vec<_>>(),"issues":c.issues,"missing":c.missing,"legacy_rules":c.legacy_rules}),
        )
    }
    pub fn apply_import(&self, req: ImportRequest) -> Result<String> {
        Change::Import(req).submit()
    }
    pub(super) fn apply_import_locked(&self, req: ImportRequest) -> Result<String> {
        let c = self.import_candidate(&req)?;
        ensure!(c.issues.is_empty(), "无法应用：{}", c.issues.join("、"));
        if !req.credentials.is_empty() {
            ensure!(req.base.is_some(), "补录凭据前请先预览端点");
            ensure!(
                c.supplied == req.credentials.len(),
                "凭据端点已变化，请重新预览"
            );
        }
        self.apply_profile(
            c.profile,
            if req.refresh {
                ApplyMode::Refresh
            } else {
                ApplyMode::Apply
            },
            true,
        )
    }
}

pub fn valid_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|s| !s.split(['/', '?', '#']).next().unwrap_or("").is_empty())
        && !url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\\'))
}

pub(super) fn empty_profile() -> Result<Profile> {
    Ok(serde_json::from_str(EXAMPLE)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private_write;

    fn controller(dir: &std::path::Path, profile: &Profile) -> Result<Controller> {
        let c = Controller::in_directory(dir);
        private_write(&c.profile_path, &serde_json::to_vec(profile)?)?;
        private_write(&c.path("token"), b"0123456789abcdef0123456789abcdef")?;
        Ok(c)
    }
    fn request(data: &str) -> ImportRequest {
        ImportRequest {
            data: data.into(),
            url: None,
            base: None,
            refresh: false,
            source_id: None,
            credentials: BTreeMap::new(),
            keep_local: None,
            template: Template::Original,
        }
    }

    #[test]
    fn common_clash_protocols_groups_and_rules_pass_the_real_kernel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let req = request(
            r#"
proxies:
  - {name: Socks, type: socks5, server: 127.0.0.1, port: 12340}
  - {name: Web, type: http, tls: true, server: localhost, port: 12341}
  - {name: SS, type: ss, cipher: aes-256-gcm, password: test-pass, server: localhost, port: 12342}
  - {name: Trojan, type: trojan, password: test-pass, server: localhost, port: 12343, network: ws, ws-opts: {path: /web}}
  - {name: Vless, type: vless, uuid: 361699cd-d5b4-4bca-9b6c-c05511b919bd, server: localhost, port: 12344, network: grpc, grpc-opts: {grpc-service-name: test}}
proxy-groups:
  - {name: Choice, type: select, proxies: [Auto, DIRECT]}
  - {name: Auto, type: url-test, proxies: [SS, Trojan, Vless], interval: 300, tolerance: 50}
rules:
  - 'AND,((NETWORK,UDP),(IP-CIDR,192.0.2.0/24,no-resolve)),REJECT'
  - 'DOMAIN-KEYWORD,office,Choice'
  - 'MATCH,Choice'
"#,
        );
        let candidate = c.import_candidate(&req)?;
        assert!(candidate.issues.is_empty(), "{:?}", candidate.issues);
        assert_eq!(candidate.profile.rules[0].no_resolve, Some(true));
        assert_eq!(candidate.profile.rules[1].domain_keyword, ["office"]);
        let preview = c.preview_import(&req)?;
        assert_eq!(preview["nodes"], 5);
        assert_eq!(preview["issues"], json!([]));
        let mut s = c.snapshot(candidate.profile)?;
        template_rules(&mut s.profile, Template::China)?;
        let config = s.render_in(dir.path())?;
        assert!(
            config["route"]["rule_set"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["type"] == "local"
                    && std::path::Path::new(r["path"].as_str().unwrap()).starts_with(dir.path()))
        );
        c.check_snapshot(&s)
    }

    #[test]
    fn refresh_keeps_local_settings_rules_and_selected_group_member() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = empty_profile()?;
        p.mixed_port = 4777;
        p.real_ip_domains = vec!["printer.test".into(), "+.lab.test".into()];
        p.nodes =
            serde_json::from_value(json!([{"tag":"local","server":"localhost","port":5129}]))?;
        p.local_rules =
            serde_json::from_value(json!([{"domain":["office.test"],"outbound":"local"}]))?;
        let c = controller(dir.path(), &p)?;
        let mut req = request(
            "proxies:\n  - {name: A, type: socks5, server: localhost, port: 4321}\nproxy-groups:\n  - {name: Pick, type: select, proxies: [A, DIRECT]}",
        );
        req.url = Some("https://sub.example/path".into());
        req.template = Template::China;
        let mut first = c.import_candidate(&req)?.profile;
        assert!(first.nodes.iter().any(|n| n.tag == "local"));
        assert_eq!(first.mixed_port, 4777);
        assert_eq!(first.real_ip_domains, p.real_ip_domains);
        first.groups[0].selected = "direct".into();
        private_write(&c.profile_path, &serde_json::to_vec(&first)?)?;
        assert_eq!(c.subscription_url(None, None)?, "https://sub.example/path");
        req.refresh = true;
        req.source_id = first.subscription.as_ref().map(|s| s.id.clone());
        req.url = None;
        req.template = Template::Original;
        let refreshed = c.import_candidate(&req)?;
        assert_eq!(
            refreshed
                .profile
                .subscription
                .as_ref()
                .and_then(|s| s.url.as_deref()),
            Some("https://sub.example/path")
        );
        assert!(refreshed.issues.is_empty());
        assert_eq!(refreshed.profile.local_rules.len(), 1);
        assert_eq!(refreshed.profile.real_ip_domains, p.real_ip_domains);
        assert_eq!(refreshed.profile.groups[0].selected, "direct");
        assert_eq!(refreshed.profile.fallback, "selected");
        assert!(
            refreshed
                .profile
                .rules
                .iter()
                .any(|r| r.rule_set.iter().any(|t| t == "geoip-builtin-cn"))
        );
        req.base = Some("stale".into());
        assert!(
            c.apply_import_locked(req)
                .unwrap_err()
                .to_string()
                .contains("已变化")
        );
        let invalid =
            request("proxy-providers: {company: {type: file}}\nrules: ['RULE-SET,company,DIRECT']");
        assert!(!c.import_candidate(&invalid)?.issues.is_empty());
        Ok(())
    }

    #[test]
    fn clash_checks_transport_options_even_when_replacing_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let mut req = request(
            "proxies: [{name: web, type: http, server: localhost, port: 9443, tls: 'true'}]\nrules: ['PROCESS-NAME,app,web']",
        );
        assert!(!c.import_candidate(&req)?.issues.is_empty());
        req.template = Template::Basic;
        let candidate = c.import_candidate(&req)?;
        assert!(candidate.issues.is_empty());
        assert_eq!(
            c.snapshot(candidate.profile)?.render()?["outbounds"][1]["tls"]["enabled"],
            true
        );
        for (before, after) in [
            ("'true'", "maybe"),
            ("type: http", "type: socks5"),
            ("type: http", "type: direct, interface-name: en1"),
        ] {
            let mut bad = request(&req.data.replace(before, after));
            bad.template = Template::China;
            assert!(!c.import_candidate(&bad)?.issues.is_empty(), "{after}");
        }
        Ok(())
    }

    #[test]
    fn clash_resolves_address_rules_in_order_with_a_remote_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let prefix = "proxies: [{name: web, type: http, server: localhost, port: 9443}]\n";
        for condition in ["IP-CIDR,192.0.2.0/24", "GEOIP,CN"] {
            for (suffix, should_resolve) in [("", true), (",no-resolve", false)] {
                let req = request(&format!(
                    "{prefix}rules: ['{condition},DIRECT{suffix}', 'DOMAIN,example.test,web', 'MATCH,web']"
                ));
                let cnd = c.import_candidate(&req)?;
                assert!(cnd.issues.is_empty());
                let config = c.snapshot(cnd.profile)?.render_in(dir.path())?;
                let rules = config["route"]["rules"].as_array().unwrap();
                assert_eq!(rules[0]["action"] == "resolve", should_resolve);
                if should_resolve {
                    assert_eq!(rules[0]["network"], "tcp");
                    assert_eq!(rules[1]["network"], "udp");
                    assert_eq!(rules[2]["outbound"], "direct");
                    assert!(rules[0].get("rules").is_none());
                } else {
                    assert!(!rules.iter().any(|r| r["action"] == "resolve"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn remote_personal_rules_and_old_endpoints_do_not_survive_a_source_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut local = empty_profile()?;
        local.local_rules =
            serde_json::from_value(json!([{"domain":["mine.test"],"outbound":"direct"}]))?;
        let c = controller(dir.path(), &local)?;
        let mut remote = empty_profile()?;
        remote.nodes = serde_json::from_value(json!([{"tag":"a","server":"a.test","port":1080}]))?;
        remote.local_rules =
            serde_json::from_value(json!([{"domain":["provider.test"],"outbound":"a"}]))?;
        let mut req = request(&serde_json::to_string(&remote)?);
        req.url = Some("https://a.test/feed".into());
        let first = c.import_candidate(&req)?.profile;
        assert!(first.local_rules == local.local_rules);
        assert!(first.rules == remote.local_rules);
        private_write(&c.profile_path, &serde_json::to_vec(&first)?)?;
        req.source_id = first.subscription.as_ref().map(|s| s.id.clone());
        remote.local_rules.clear();
        req.data = serde_json::to_string(&remote)?;
        req.url = None;
        req.refresh = true;
        let refreshed = c.import_candidate(&req)?;
        assert!(refreshed.profile.rules.is_empty() && refreshed.issues.is_empty());
        let mut other = request("proxies: [{type: http, name: b, server: b.test, port: 80}]");
        other.url = Some("https://b.test/feed".into());
        let changed = c.import_candidate(&other)?;
        assert!(changed.issues.is_empty());
        assert_eq!(changed.profile.nodes.len(), 1);
        assert_eq!(changed.profile.nodes[0].tag, "b");
        private_write(&c.profile_path, &serde_json::to_vec(&changed.profile)?)?;
        assert!(c.preview_import(&req).is_err());
        assert!(c.apply_import_locked(req).is_err());
        Ok(())
    }

    #[test]
    fn sharing_an_authenticated_node_requests_its_password_on_another_mac() -> Result<()> {
        let source = tempfile::tempdir()?;
        let dest = tempfile::tempdir()?;
        let mut profile = empty_profile()?;
        profile.nodes = serde_json::from_value(json!([{
            "tag":"node","server":"proxy.test","port":1080,"username":"user","password":"******"
        }]))?;
        let original = controller(source.path(), &profile)?;
        let other = controller(dest.path(), &empty_profile()?)?;
        let exported = serde_json::to_value(original.shareable_profile()?)?;
        assert!(exported["nodes"][0].get("password").is_none());
        let preview = other.preview_import(&request(&exported.to_string()))?;
        assert_eq!(preview["missing"][0]["tag"], "node");
        let raw = other.import_candidate(&request(&serde_json::to_string(&profile)?))?;
        assert!(raw.missing.is_empty());
        assert_eq!(raw.profile.nodes[0].password.as_deref(), Some("******"));
        Ok(())
    }

    #[test]
    fn missing_native_credential_can_be_supplied_for_the_exact_preview_endpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let mut native = empty_profile()?;
        native.nodes = serde_json::from_value(
            json!([{"tag":"entry","protocol":"http","server":"import.example",
            "port":443,"username":"user","credential":"f".repeat(64),"options":{"tls":true}}]),
        )?;
        let mut req = request(&serde_json::to_string(&native)?);
        let preview = c.preview_import(&req)?;
        let account = preview["missing"][0]["account"]
            .as_str()
            .context("缺少补录入口")?;
        req.credentials
            .insert(account.into(), "local-test-password".into());
        let filled = c.preview_import(&req)?;
        assert_eq!(filled["issues"], json!([]));
        assert!(!filled.to_string().contains("local-test-password"));
        native.nodes[0].server = "changed.example".into();
        req.data = serde_json::to_string(&native)?;
        assert_ne!(c.preview_import(&req)?["missing"][0]["account"], account);
        Ok(())
    }

    #[test]
    fn importing_a_password_from_profile_requires_the_same_endpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = empty_profile()?;
        p.nodes = serde_json::from_value(json!([{"tag":"p","server":"localhost","port":1080,
            "username":"u","password":"only-for-original"}]))?;
        let c = controller(dir.path(), &p)?;
        p.nodes[0].password = None;
        let exact = c.import_candidate(&request(&serde_json::to_string(&p)?))?;
        assert_eq!(
            exact.profile.nodes[0].password.as_deref(),
            Some("only-for-original")
        );
        p.nodes[0].server = "other.example".into();
        let changed = c.import_candidate(&request(&serde_json::to_string(&p)?))?;
        assert!(changed.profile.nodes[0].password.is_none());
        assert_eq!(changed.missing.len(), 1);
        Ok(())
    }

    #[test]
    fn legacy_subscription_requires_its_original_url_from_the_user() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let url = "https://example.org/private-feed";
        let id = format!("{:x}", Sha256::digest(url.as_bytes()));
        let mut p = empty_profile()?;
        p.subscription = Some(serde_json::from_value(
            json!({"id":id,"updated":1,"nodes":[],"groups":[]}),
        )?);
        let c = controller(dir.path(), &p)?;
        assert!(c.subscription_url(Some(&id), None).is_err());
        assert!(
            c.subscription_url(Some(&id), Some("https://other.example"))
                .is_err()
        );
        assert_eq!(c.subscription_url(Some(&id), Some(url))?, url);
        Ok(())
    }

    #[test]
    fn legacy_mixed_ownership_requires_identifying_the_actual_personal_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = empty_profile()?;
        p.subscription = Some(serde_json::from_value(
            json!({"id":"old","updated":1,"nodes":[],"groups":[]}),
        )?);
        p.local_rules = serde_json::from_value(json!([
            {"domain":["mine.test"],"outbound":"direct"},{"domain":["remote.test"],"outbound":"direct"}
        ]))?;
        let c = controller(dir.path(), &p)?;
        let mut req = request("proxies: [{type: http, name: web, server: next.test, port: 80}]");
        req.refresh = true;
        req.source_id = Some("old".into());
        let preview = c.preview_import(&req)?;
        assert!(!preview["issues"].as_array().unwrap().is_empty());
        req.keep_local = Some(vec![
            preview["legacy_rules"][0]["id"].as_str().unwrap().into(),
        ]);
        req.base = Some(preview["base"].as_str().unwrap().into());
        let next = c.import_candidate(&req)?;
        assert!(next.issues.is_empty());
        assert_eq!(next.profile.local_rules.len(), 1);
        assert!(next.profile.local_rules[0] == p.local_rules[0]);
        assert!(next.profile.subscription.unwrap().separate_local_rules);
        Ok(())
    }
}
