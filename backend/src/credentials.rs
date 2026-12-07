use crate::{Controller, Profile, Snapshot, config::Node, private_write};
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, Mac};
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs};

const SERVICE: &str = "io.localproxy.node";

impl Snapshot {
    // 旧版本的源快照可能只有可变的钥匙串引用。回滚取用已经交给内核的值。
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
pub(super) fn store_password(account: &str, value: &str) -> Result<()> {
    Ok(set_generic_password(SERVICE, account, value.as_bytes())?)
}

impl Node {
    pub(super) fn endpoint_key(&self) -> Result<String> {
        // 标签、端点、账号和 TLS 身份共同决定可使用的本机凭据。
        let identity = serde_json::to_vec(&(
            &self.tag,
            self.protocol,
            self.server.to_ascii_lowercase(),
            self.port,
            &self.username,
            self.options.clone().unwrap_or_default(),
        ))?;
        Ok(format!("{:x}", Sha256::digest(identity)))
    }

    pub(super) fn account(&self) -> Result<String> {
        Ok(format!(
            "{}:{}",
            self.endpoint_key()?,
            self.credential.as_deref().unwrap_or("user")
        ))
    }
}

impl Controller {
    pub(crate) fn remember_legacy_endpoints(&self) -> Result<()> {
        let path = self.path("legacy-credential-endpoints.json");
        if path.try_exists()? {
            return Ok(());
        }
        let mut entries = BTreeMap::new();
        // 只登记升级前磁盘上已有的节点。以后导入的配置无法扩大旧钥匙串的适用范围。
        if let Ok(profile) = self.profile() {
            for node in profile
                .nodes
                .iter()
                .filter(|n| n.protocol.is_socks() && !n.username.is_empty() && n.password.is_none())
            {
                entries.insert(node.tag.clone(), node.endpoint_key()?);
            }
        }
        private_write(&path, &serde_json::to_vec(&entries)?)
    }

    pub fn credential_accounts(&self) -> Result<BTreeMap<String, String>> {
        Self::accounts_for(&self.profile()?)
    }

    fn accounts_for(p: &Profile) -> Result<BTreeMap<String, String>> {
        p.nodes
            .iter()
            .filter(|n| n.requires_secret())
            .map(|n| Ok((n.tag.clone(), n.account()?)))
            .collect()
    }

    pub fn panel_state(&self) -> Result<serde_json::Value> {
        let _lock = self.lock()?;
        let text = self.profile_text()?;
        let (accounts, issue) = match serde_json::from_str(&text) {
            Ok(profile) => (Self::accounts_for(&profile)?, None),
            Err(e) => (BTreeMap::new(), Some(e.to_string())),
        };
        Ok(
            serde_json::json!({"text":text,"path":self.profile_location()?,"accounts":accounts,"issue":issue}),
        )
    }

    pub fn update_password(&self, tag: &str, expected: &str, value: Option<&str>) -> Result<()> {
        let _lock = self.lock()?;
        ensure!(
            self.credential_accounts()?
                .get(tag)
                .is_some_and(|a| a == expected),
            "节点端点已变化，请重新读取并确认"
        );
        if let Some(value) = value {
            ensure!(!value.is_empty(), "请填写节点凭据");
            store_password(expected, value)
        } else {
            match delete_generic_password(SERVICE, expected) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(e) => Err(e.into()),
            }
        }
    }

    pub(super) fn lookup_password(&self, n: &Node) -> Result<Option<String>> {
        let account = n.account()?;
        match get_generic_password(SERVICE, &account) {
            Ok(bytes) => return Ok(Some(String::from_utf8(bytes)?)),
            Err(e) if e.code() == -25300 => {}
            Err(e) => return Err(e.into()),
        }
        if n.credential.is_some() {
            return Ok(None);
        }
        let legacy: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(self.path("legacy-credential-endpoints.json"))?)?;
        if legacy.get(&n.tag) != Some(&n.endpoint_key()?) {
            return Ok(None);
        }
        let value = match get_generic_password("local-proxy.socks", &n.tag) {
            Ok(bytes) => String::from_utf8(bytes)?,
            Err(e) if e.code() == -25300 => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        set_generic_password(SERVICE, &account, value.as_bytes())?;
        Ok(Some(value))
    }

    pub(super) fn resolve_credentials(&self, s: &mut Snapshot) -> Result<()> {
        for n in &s.profile.nodes {
            if n.requires_secret() && n.password.is_none() && !s.passwords.contains_key(&n.tag) {
                s.passwords.insert(
                    n.tag.clone(),
                    self.lookup_password(n)?
                        .with_context(|| format!("请为节点 {} 的当前端点保存凭据", n.tag))?,
                );
            }
        }
        Ok(())
    }

    pub(super) fn seal_credentials(&self, s: &mut Snapshot) -> Result<bool> {
        let mut changed = false;
        for n in &mut s.profile.nodes {
            if let Some(value) = n.password.take() {
                // 不同密码使用不同引用。候选配置应用失败时，旧快照仍能取回原密码。
                let mut mac = Hmac::<Sha256>::new_from_slice(s.secret.as_bytes())?;
                mac.update(n.endpoint_key()?.as_bytes());
                mac.update(value.as_bytes());
                n.credential = Some(format!("{:x}", mac.finalize().into_bytes()));
                set_generic_password(SERVICE, &n.account()?, value.as_bytes())?;
                s.passwords.insert(n.tag.clone(), value);
                changed = true;
            }
        }
        Ok(changed)
    }

    pub(super) fn save_applied(&self, s: &Snapshot) -> Result<()> {
        ensure!(
            s.profile.nodes.iter().all(|n| n.password.is_none()),
            "应用快照中仍有明文节点凭据"
        );
        private_write(
            &self.path("applied.json"),
            &serde_json::to_vec(&serde_json::json!({"profile":s.profile}))?,
        )
    }

    pub(super) fn load_applied(&self, bytes: &[u8]) -> Result<Snapshot> {
        let mut s: Snapshot = serde_json::from_slice(bytes)?;
        if s.secret.is_empty() {
            s.secret = fs::read_to_string(self.path("token"))?;
        }
        Ok(s)
    }

    pub fn secure_legacy_snapshot(&self) -> Result<()> {
        let _lock = self.lock()?;
        let profile = self.profile()?;
        let legacy_path = self.path("legacy-credential-endpoints.json");
        let mut legacy: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(&legacy_path)?)?;
        if !legacy.is_empty() {
            for node in &profile.nodes {
                if legacy.get(&node.tag) != Some(&node.endpoint_key()?) {
                    continue;
                }
                if node.credential.is_none() && node.password.is_none() {
                    let account = node.account()?;
                    match get_generic_password(SERVICE, &account) {
                        Ok(_) => {}
                        Err(e) if e.code() == -25300 => {
                            match get_generic_password("local-proxy.socks", &node.tag) {
                                Ok(bytes) => set_generic_password(SERVICE, &account, &bytes)?,
                                Err(e) if e.code() == -25300 => {}
                                Err(e) => return Err(e.into()),
                            }
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                legacy.remove(&node.tag);
            }
            private_write(&legacy_path, &serde_json::to_vec(&legacy)?)?;
        }
        if profile.nodes.iter().any(|n| n.password.is_some()) {
            let mut current = Snapshot {
                profile,
                passwords: BTreeMap::new(),
                secret: fs::read_to_string(self.path("token"))?,
            };
            self.seal_credentials(&mut current)?;
            private_write(
                &self.profile_location()?,
                &serde_json::to_vec_pretty(&current.profile)?,
            )?;
        }
        let path = self.path("applied.json");
        if !path.try_exists()? {
            return Ok(());
        }
        let old: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        if old.get("passwords").is_none() && old.get("secret").is_none() {
            return Ok(());
        }
        let Some(mut s) = self.last()? else {
            return Ok(());
        };
        for n in &mut s.profile.nodes {
            if n.password.is_none() {
                n.password = s.passwords.remove(&n.tag);
            }
        }
        self.seal_credentials(&mut s)?;
        self.save_applied(&s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_edit_rejects_an_endpoint_replaced_since_panel_load() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = Controller {
            dir: dir.path().into(),
            profile_path: dir.path().join("profile.json"),
        };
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
        let account = serde_json::from_value::<Node>(original.clone())?.account()?;
        for (field, value) in [
            ("protocol", json!("socks5")),
            ("server", json!("elsewhere.example")),
            ("port", json!(443)),
            ("username", json!("other")),
            ("options", json!({"tls":true,"server_name":"other.example"})),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            assert_ne!(serde_json::from_value::<Node>(changed)?.account()?, account);
        }
        let mut relabeled = original;
        relabeled["label"] = json!("显示名称");
        assert_eq!(
            serde_json::from_value::<Node>(relabeled)?.account()?,
            account
        );
        Ok(())
    }
}
