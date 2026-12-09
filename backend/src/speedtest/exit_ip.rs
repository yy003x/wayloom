use crate::{
    Controller, Profile, Snapshot, config::RoutingMode, manager, platform::macos, service,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Seek,
    os::unix::{fs::MetadataExt, process::CommandExt},
    process::Command,
};

impl Profile {
    fn exit_ip_targets(&self) -> Vec<&str> {
        match self.mode {
            RoutingMode::Direct => return vec!["direct"],
            RoutingMode::Global => return vec![self.default_selection()],
            RoutingMode::Rule => {}
        }
        let mut routed = Vec::new();
        for tag in std::iter::once(self.fallback.as_str()).chain(
            self.local_rules
                .iter()
                .chain(&self.rules)
                .map(|r| r.outbound.as_str()),
        ) {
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

impl Controller {
    pub(crate) fn selection_context(&self) -> Result<Option<(Snapshot, Value, u64)>> {
        let _lock = self.lock()?;
        ensure!(self.is_enabled()?, "代理服务已停止");
        let active = self.last()?.context("尚未应用代理配置")?;
        if active.profile.tun && !manager::running_tun_supports_proxies()? {
            return Ok(None);
        }
        // 每次应用都原子替换快照；同名节点更换端点或凭据也会使旧查询失效。
        let revision = fs::metadata(self.path("applied.json"))?.ino();
        let state = self
            .api(&active, "proxies")
            .context("无法读取活动内核的节点选择")?;
        Ok(Some((active, state, revision)))
    }

    pub fn exit_ip_selections(&self) -> Result<Value> {
        let Some((active, state, revision)) = self.selection_context()? else {
            return Ok(json!({"revision":0, "selections":[], "requiresUpdate":true}));
        };
        let selections: Vec<_> = active
            .profile
            .exit_ip_targets()
            .into_iter()
            .map(|target| match service::outbound_chain(&state, target) {
                Ok(chain) => json!({"target":target, "chain":chain}),
                Err(error) => json!({"target":target, "chain":[], "error":format!("{error:#}")}),
            })
            .collect();
        Ok(json!({"revision":revision, "selections":selections}))
    }

    pub fn automatic_selections(&self) -> Result<BTreeMap<String, String>> {
        let (active, state, _) = self
            .selection_context()?
            .context("请更新正在运行的 TUN 后台以查看自动选择")?;
        let proxies = state["proxies"].as_object().context("控制端未返回出口组")?;
        let mut selected = BTreeMap::new();
        for group in active
            .profile
            .groups
            .iter()
            .filter(|g| g.url_test.is_some())
        {
            if let Some(now) = proxies
                .get(&group.tag)
                .and_then(|v| v["now"].as_str())
                .filter(|v| !v.is_empty())
            {
                selected.insert(group.tag.clone(), now.to_owned());
            }
        }
        Ok(selected)
    }

    pub fn exit_ip_trace(&self, target: &str, node: &str, expected_revision: u64) -> Result<()> {
        let (mut active, state, revision) = self
            .selection_context()?
            .context("请在「设置」更新运行中的 TUN 后台后查询节点出口")?;
        ensure!(
            revision == expected_revision
                && active.profile.exit_ip_targets().contains(&target)
                && service::outbound_chain(&state, target)?.last() == Some(&node),
            "所选出口已更改，请重新查询"
        );
        self.load_profile_passwords(&mut active, Some(node))?;
        let config = self.node_probe_config(active, node)?;
        let mut input = tempfile::tempfile()?;
        serde_json::to_writer(&input, &config)?;
        input.rewind()?;
        // 探测进程直接替换本进程：面板超时或切换节点时能终止同一 PID。凭据只经匿名文件传入。
        Err(Command::new(macos::kernel()?)
            .args([
                "tools",
                "fetch",
                "--disable-color",
                "-c",
                "/dev/stdin",
                "--outbound",
                node,
                "https://one.one.one.one/cdn-cgi/trace",
            ])
            .stdin(input)
            .exec()
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_live_group_even_when_the_probe_site_routes_direct() -> Result<()> {
        let mut p: Profile = serde_json::from_value(json!({
            "tun":true,"system_proxy":false,"mixed_port":2080,"api_port":2081,
            "nodes":[],"final":"direct",
            "rules":[{"domain":["office.example"],"outbound":"office"},
                     {"domain":["ai.example"],"outbound":"region"}],
            "groups":[{"tag":"region","outbounds":["auto"],"selected":"auto"},
                      {"tag":"auto","outbounds":["a","b"],"selected":"a"}]
        }))?;
        assert_eq!(p.exit_ip_targets(), ["region"]);
        p.rules.clear();
        p.selected = Some("direct".into());
        p.fallback = "p".into();
        assert_eq!(p.exit_ip_targets(), ["p"]);
        p.fallback = "selected".into();
        assert_eq!(p.exit_ip_targets(), ["selected"]);
        p.fallback = "direct".into();
        assert_eq!(p.exit_ip_targets(), ["direct"]);
        let state = json!({"proxies":{"region":{"now":"auto"},"auto":{"now":"b"},"b":{}}});
        assert_eq!(
            service::outbound_chain(&state, "region")?,
            ["region", "auto", "b"]
        );
        p.mode = RoutingMode::Global;
        p.selected = Some("office".into());
        assert_eq!(p.exit_ip_targets(), ["office"]);
        p.mode = RoutingMode::Direct;
        assert_eq!(p.exit_ip_targets(), ["direct"]);
        Ok(())
    }
}
