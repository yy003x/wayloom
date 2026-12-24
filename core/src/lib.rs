mod config;
mod corplink;
pub mod desktop;
mod diagnostics;
mod edit;
pub mod layout;
mod preferences;
pub mod proxy;
mod speedtest;
pub use speedtest::{PanelExitTest, validate_latency_url};
pub mod imports;
mod protocol;
mod rule_data;
mod rule_update;
mod service_file;
pub use config::{Profile, Snapshot};

#[cfg(not(windows))]
#[path = "platform/macos/mod.rs"]
mod platform;
#[cfg(windows)]
#[path = "platform/windows/mod.rs"]
mod platform;
#[cfg(not(windows))]
pub use platform::{Change, NetworkSwitch, dns, manager, service};
pub use platform::{Controller, private_write};

impl Controller {
    pub fn shareable_profile(&self) -> anyhow::Result<Profile> {
        let mut profile = self.profile()?;
        for node in &mut profile.nodes {
            node.password = None;
        }
        profile.subscription = None;
        // 规则包由接收方独立导入，分享文件不带本机缓存或回退记录。
        profile.stabilize_service_rules();
        profile.rule_pack = None;
        Ok(profile)
    }

    pub fn desktop_profile(&self) -> anyhow::Result<serde_json::Value> {
        use serde_json::json;
        let text = self.profile_text()?;
        let mut p: Profile = serde_json::from_str(&text)?;
        Self::overlay_corp(&mut p, &self.corp_path())?;
        let probe_error = self.check_probe_owner().err().map(|error| format!("{error:#}"));
        if probe_error.is_some() {
            p.tun_checks.company_url = None;
        }
        let mut services = std::collections::BTreeMap::new();
        let effective = p.expand_services(|index, name, classification| {
            services.insert(index, (name.to_owned(), classification));
        })?;
        let aliases = p.service_tags();
        let mut local_rules = Vec::new();
        for (source, rules) in [
            ("personal", &effective.routes.personal),
            ("internal", &effective.routes.internal),
            ("import", &effective.routes.ordinary),
            ("system", &effective.routes.system),
        ] {
            for rule in rules {
                let mut entry = serde_json::to_value(rule)?;
                let mut origin = source;
                if let Some((name, classification)) = services.get(&local_rules.len()) {
                    entry["service"] = json!(name);
                    if *classification {
                        origin = "classification";
                    }
                }
                entry["source"] = json!(origin);
                local_rules.push(entry);
            }
        }
        let rule_entries = local_rules.split_off(effective.routes.personal.len() + effective.routes.internal.len());
        let mut service_entries = Vec::new();
        if p.service_groups.is_some() {
            for name in p.service_names() {
                let rules: Vec<_> = p
                    .service_rules
                    .iter()
                    .flatten()
                    .filter(|r| p.service_id(&r.outbound) == name)
                    .collect();
                service_entries.push(json!({
                    "name": name, "label": p.service_label(name), "tag": aliases[name], "node": p.service_pin(name), "rules": rules,
                    "default_outlet": p.service_default(name),
                    "target": p.service_target(name, &aliases),
                }));
            }
        }
        // 摘要只投影页面字段，避免将节点密码和私有订阅地址带入 WebView。
        let nodes: anyhow::Result<Vec<_>> = p.nodes.iter().map(|n| Ok(json!({
            "tag":n.tag, "label":n.label, "protocol":n.protocol, "corplink":n.is_corplink(),
            "server":n.server, "port":n.port, "account":n.requires_secret().then(|| n.endpoint_key()).transpose()?,
            "has_password":n.password.as_ref().is_some_and(|v| !v.is_empty())
        }))).collect();
        Ok(json!({
            "version":env!("CARGO_PKG_VERSION"), "mode":p.mode, "mixed_port":p.mixed_port,
            "profile_path":self.profile_location().to_string_lossy(),
            "system_rules_path":self.system_path(),
            "rule_pack_version":p.rule_pack.as_ref().map(|r|&r.version),
            "rule_pack_rollback":p.rule_pack.as_ref().is_some_and(|r|r.previous.is_some()),
            "tun":p.tun, "system_proxy":p.system_proxy, "nodes":nodes?, "revision":profile_revision(&text),
            "selected":p.default_selection(), "group_entries":p.groups, "service_entries":service_entries,
            "service_outlets":p.service_outlets().collect::<Vec<_>>(),
            "overseas_groups":p.service_outlet_groups(),
            "uses_shared_outlet":effective.rule_uses_shared_outlet(p.rule_lookup_outlet()),
            "imported_service_rule_count":p.service_rules.as_ref().filter(|rules| !rules.is_empty()).map(Vec::len),
            "fallback":p.fallback,"dns":p.dns,"tun_checks":p.tun_checks,"api_port":p.api_port,
            "rule_entries":rule_entries, "ordinary_rule_count":effective.routes.ordinary.len(),
            "service_names":p.service_names(), "local_rules":local_rules,
            "rule_revision":p.rule_revision()?, "personal_rule_count":effective.routes.personal.len(), "subscription":p.subscription.as_ref().filter(|s|s.url.is_some()).map(|s|json!({"id":s.id,"updated":s.updated})),
            "platform":std::env::consts::OS,
            "uses_corplink":effective.nodes.iter().any(|n| n.is_corplink()),
            "probe_error":probe_error,
            "groups":p.groups.len(), "rules":effective.routes.ordered().count(),
            "subscription_id":p.subscription.as_ref().filter(|s|s.url.is_some()).map(|s|&s.id)
        }))
    }
}

impl Profile {
    fn rule_revision(&self) -> anyhow::Result<String> {
        // 两端都使用已叠加内网规则的配置。运行快照可省略订阅来源和节点密码。
        let mut routing = self.clone();
        routing.subscription = None;
        for node in &mut routing.nodes {
            node.password = None;
        }
        Ok(profile_revision(&serde_json::to_string(&routing)?))
    }
}

fn profile_revision(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
