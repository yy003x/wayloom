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
        Ok(profile)
    }

    pub fn desktop_profile(&self) -> anyhow::Result<serde_json::Value> {
        use serde_json::json;
        let text = self.profile_text()?;
        let p: Profile = serde_json::from_str(&text)?;
        // 摘要只投影页面字段，避免将节点密码和私有订阅地址带入 WebView。
        let nodes: anyhow::Result<Vec<_>> = p.nodes.iter().map(|n| Ok(json!({
            "tag":n.tag, "label":n.label, "protocol":n.protocol,
            "server":n.server, "port":n.port, "account":n.requires_secret().then(|| n.endpoint_key()).transpose()?,
            "has_password":n.password.as_ref().is_some_and(|v| !v.is_empty())
        }))).collect();
        Ok(json!({
            "version":env!("CARGO_PKG_VERSION"), "mode":p.mode, "mixed_port":p.mixed_port,
            "tun":p.tun, "system_proxy":p.system_proxy, "nodes":nodes?, "revision":profile_revision(&text),
            "selected":p.default_selection(), "group_entries":p.groups,
            "fallback":p.fallback,"dns":p.dns,"tun_checks":p.tun_checks,"api_port":p.api_port,
            "rule_entries":p.rules,"local_rules":p.local_rules, "subscription":p.subscription.as_ref().filter(|s|s.url.is_some()).map(|s|json!({"id":s.id,"updated":s.updated})),
            "platform":std::env::consts::OS,
            "groups":p.groups.len(), "rules":p.rules.len()+p.local_rules.len(),
            "subscription_id":p.subscription.filter(|s|s.url.is_some()).map(|s|s.id)
        }))
    }
}

fn profile_revision(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
