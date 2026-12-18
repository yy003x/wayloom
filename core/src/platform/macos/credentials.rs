use crate::{Controller, Profile, Snapshot, config::Node, private_write};
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{collections::BTreeMap, fs};

impl Snapshot {
    // 回滚使用已经交给内核的值，即使个人配置里的密码刚被修改。
    pub(crate) fn recover_runtime_passwords(&mut self, runtime: &serde_json::Value) -> Result<()> {
        let outbounds = runtime["outbounds"]
            .as_array()
            .context("活动配置缺少出口")?;
        for node in self
            .profile
            .nodes
            .iter_mut()
            .filter(|n| n.requires_secret())
        {
            let outbound = outbounds
                .iter()
                .find(|o| o["tag"] == node.tag)
                .context("活动配置缺少原节点")?;
            let key = if node.protocol == crate::protocol::Protocol::Vless {
                "uuid"
            } else {
                "password"
            };
            let value = outbound[key].as_str().context("活动配置缺少节点凭据")?;
            node.password = None;
            self.passwords.insert(node.tag.clone(), value.to_owned());
        }
        Ok(())
    }
}
impl Node {
    fn password_revision(&self, secret: &str, value: &str) -> Result<String> {
        // 生效记录只保存校验值，用于识别尚未应用的密码修改。
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
        mac.update(self.endpoint_key()?.as_bytes());
        mac.update(value.as_bytes());
        Ok(format!("{:x}", mac.finalize().into_bytes()))
    }
}

impl Controller {
    pub fn credential_accounts(&self) -> Result<BTreeMap<String, String>> {
        Self::accounts_for(&self.profile()?)
    }

    fn accounts_for(p: &Profile) -> Result<BTreeMap<String, String>> {
        p.nodes
            .iter()
            .filter(|n| n.requires_secret())
            .map(|n| Ok((n.tag.clone(), n.endpoint_key()?)))
            .collect()
    }

    pub fn panel_state(&self) -> Result<serde_json::Value> {
        let _lock = self.lock()?;
        let text = self.profile_text()?;
        let (accounts, rules, issue) = match serde_json::from_str::<Profile>(&text) {
            Ok(mut profile) => match Self::overlay_corp(&mut profile, &self.corp_path())
                .and_then(|_| profile.with_services())
            {
                Ok(effective) => (
                    Self::accounts_for(&profile)?,
                    serde_json::to_value(effective.routes.ordered().collect::<Vec<_>>())?,
                    None,
                ),
                Err(e) => (BTreeMap::new(), serde_json::json!([]), Some(e.to_string())),
            },
            Err(e) => (BTreeMap::new(), serde_json::json!([]), Some(e.to_string())),
        };
        Ok(
            serde_json::json!({"text":text,"path":self.profile_location(),"accounts":accounts,
            "revision":crate::profile_revision(&text),"ordered_rules":rules,"issue":issue}),
        )
    }

    pub fn update_password(&self, tag: &str, expected: &str, value: Option<&str>) -> Result<()> {
        let _lock = self.lock()?;
        let mut profile = self.profile()?;
        crate::edit::change_password(&mut profile, tag, expected, value)?;
        private_write(
            self.profile_location(),
            &serde_json::to_vec_pretty(&profile)?,
        )
    }

    pub(crate) fn load_profile_passwords(
        &self,
        active: &mut Snapshot,
        only: Option<&str>,
    ) -> Result<()> {
        let mut nodes = active
            .profile
            .nodes
            .iter_mut()
            .filter(|n| n.requires_secret() && only.is_none_or(|tag| n.tag == tag))
            .peekable();
        if nodes.peek().is_none() {
            return Ok(());
        }
        let current = self.profile()?;
        for n in nodes {
            let endpoint = n.endpoint_key()?;
            let source = current
                .nodes
                .iter()
                .find(|v| v.tag == n.tag)
                .with_context(|| format!("节点 {} 已移除，请应用个人配置", n.tag))?;
            ensure!(
                source.endpoint_key()? == endpoint,
                "节点 {} 的端点已更改，请应用个人配置",
                n.tag
            );
            let value = source
                .password
                .as_deref()
                .filter(|v| !v.is_empty())
                .with_context(|| format!("请在「节点密码」为 {} 填写密码或 UUID", n.tag))?;
            if let Some(revision) = active.password_revisions.get(&n.tag) {
                ensure!(
                    &n.password_revision(&active.secret, value)? == revision,
                    "节点 {} 的密码已更改，请应用个人配置",
                    n.tag
                );
            }
            if let Some(accepted) = n.password.as_ref().or_else(|| active.passwords.get(&n.tag)) {
                ensure!(
                    accepted == value,
                    "节点 {} 的密码已更改，请应用个人配置",
                    n.tag
                );
            }
            n.password = Some(value.to_owned());
        }
        Ok(())
    }

    pub(super) fn applied_bytes(&self, s: &Snapshot) -> Result<Vec<u8>> {
        let mut profile = s.profile.clone();
        let mut revisions = s.password_revisions.clone();
        for node in &mut profile.nodes {
            if let Some(value) = node
                .password
                .take()
                .as_ref()
                .or_else(|| s.passwords.get(&node.tag))
            {
                revisions.insert(node.tag.clone(), node.password_revision(&s.secret, value)?);
            }
        }
        if let Some(source) = &mut profile.subscription {
            source.url = None;
        }
        Ok(serde_json::to_vec(
            &serde_json::json!({"profile":profile,"password_revisions":revisions}),
        )?)
    }

    pub(super) fn save_applied(&self, s: &Snapshot) -> Result<()> {
        private_write(&self.path("applied.json"), &self.applied_bytes(s)?)
    }

    pub(super) fn load_applied(&self, bytes: &[u8]) -> Result<Snapshot> {
        let mut s: Snapshot = serde_json::from_slice(bytes)?;
        if s.secret.is_empty() {
            s.secret = fs::read_to_string(self.path("token"))?;
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_is_the_only_source_for_an_applied_nodes_password() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = Controller::in_directory(dir.path());
        let mut p = crate::imports::empty_profile()?;
        p.nodes = serde_json::from_value(json!([{"tag":"p","server":"localhost","port":1080,
            "username":"user"}]))?;
        private_write(&c.profile_path, &serde_json::to_vec(&p)?)?;
        private_write(&c.path("token"), b"0123456789abcdef0123456789abcdef")?;
        let account = p.nodes[0].endpoint_key()?;
        assert!(c.snapshot(c.profile()?)?.render().is_err());
        c.update_password("p", &account, Some("first 配置"))?;
        let s = c.snapshot(c.profile()?)?;
        assert_eq!(s.profile.nodes[0].password.as_deref(), Some("first 配置"));
        c.save_applied(&s)?;
        let mut active = c.last()?.unwrap();
        assert!(active.profile.nodes[0].password.is_none() && active.passwords.is_empty());
        c.load_profile_passwords(&mut active, Some("p"))?;
        assert_eq!(active.render()?["outbounds"][1]["password"], "first 配置");
        c.update_password("p", &account, Some("replacement"))?;
        assert!(
            c.load_profile_passwords(&mut c.last()?.unwrap(), Some("p"))
                .is_err()
        );
        c.update_password("p", &account, None)?;
        assert!(c.profile()?.nodes[0].password.is_none());
        assert!(
            c.load_profile_passwords(&mut c.last()?.unwrap(), Some("p"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn credential_edit_rejects_an_endpoint_replaced_since_panel_load() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = Controller::in_directory(dir.path());
        let mut p = crate::imports::empty_profile()?;
        p.nodes = serde_json::from_value(
            json!([{"tag":"same","server":"initial.test","port":1080,"username":"user"}]),
        )?;
        private_write(&c.profile_path, &serde_json::to_vec(&p)?)?;
        let state = c.panel_state()?;
        let original = state["accounts"]["same"].as_str().context("缺少端点")?;
        p.nodes[0].server = "replacement.test".into();
        private_write(&c.profile_path, &serde_json::to_vec(&p)?)?;
        assert!(
            c.update_password("same", original, Some("not-written"))
                .is_err()
        );
        assert!(c.update_password("same", original, None).is_err());
        assert_ne!(c.panel_state()?["accounts"]["same"], original);
        Ok(())
    }

    #[test]
    fn same_tag_cannot_reuse_credentials_across_endpoints_or_tls_identities() -> Result<()> {
        let original = json!({"protocol":"http","tag":"work","server":"gateway.example","port":8443,"username":"test",
            "options":{"tls":true,"server_name":"vpn.example"}});
        let account = serde_json::from_value::<Node>(original.clone())?.endpoint_key()?;
        for (field, value) in [
            ("protocol", json!("socks5")),
            ("server", json!("elsewhere.example")),
            ("port", json!(443)),
            ("username", json!("other")),
            ("options", json!({"tls":true,"server_name":"other.example"})),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            assert_ne!(
                serde_json::from_value::<Node>(changed)?.endpoint_key()?,
                account
            );
        }
        let mut relabeled = original;
        relabeled["label"] = json!("显示名称");
        assert_eq!(
            serde_json::from_value::<Node>(relabeled)?.endpoint_key()?,
            account
        );
        Ok(())
    }
}
