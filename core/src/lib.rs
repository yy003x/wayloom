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
        profile.stabilize_service_rules();
        Ok(profile)
    }

    pub fn desktop_profile(&self) -> anyhow::Result<serde_json::Value> {
        use serde_json::json;
        let text = self.profile_text()?;
        let mut p: Profile = serde_json::from_str(&text)?;
        Self::overlay_corp(&mut p, &self.corp_path())?;
        let effective = p.with_services()?;
        let aliases = p.service_tags();
        let mut service_entries = Vec::new();
        if let Some(pins) = &p.service_groups {
            for name in config::SERVICES {
                let rules: Vec<_> = p
                    .service_rules
                    .iter()
                    .flatten()
                    .filter(|r| r.outbound == name)
                    .collect();
                service_entries.push(json!({
                    "name": name, "tag": aliases[name], "node": pins.get(name), "rules": rules,
                    "default_outlet": p.service_default(name),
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
            "tun":p.tun, "system_proxy":p.system_proxy, "nodes":nodes?, "revision":profile_revision(&text),
            "selected":p.default_selection(), "group_entries":p.groups, "service_entries":service_entries,
            "overseas_groups":p.overseas_groups(),
            "imported_service_rule_count":p.service_rules.as_ref().filter(|rules| !rules.is_empty()).map(Vec::len),
            "pending_service_migration":p.pending_service_migration(),
            "fallback":effective.fallback,"dns":p.dns,"tun_checks":p.tun_checks,"api_port":p.api_port,
            "rule_entries":effective.routes.ordinary.iter().chain(&effective.routes.system).collect::<Vec<_>>(), "ordinary_rule_count":effective.routes.ordinary.len(),
            "service_names":config::SERVICES, "local_rules":effective.routes.personal.iter().chain(&effective.routes.internal).collect::<Vec<_>>(),
            "rule_revision":self.rule_revision(&text,&p)?, "personal_rule_count":effective.routes.personal.len(), "subscription":p.subscription.as_ref().filter(|s|s.url.is_some()).map(|s|json!({"id":s.id,"updated":s.updated})),
            "platform":std::env::consts::OS,
            "groups":p.groups.len(), "rules":effective.routes.ordered().count(),
            "subscription_id":p.subscription.as_ref().filter(|s|s.url.is_some()).map(|s|&s.id)
        }))
    }
    fn rule_revision(&self, text: &str, p: &Profile) -> anyhow::Result<String> {
        Ok(profile_revision(&format!(
            "{}:{}",
            profile_revision(text),
            serde_json::to_string(&p.routes.internal)?
        )))
    }
}

fn profile_revision(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
