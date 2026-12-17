use super::{Group, Profile, Rule};
use anyhow::{Result, ensure};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

pub(crate) const SERVICES: [&str; 5] = ["Anthropic", "Models", "General", "Leisure", "Checks"];
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../config/sing-box/service-rules.json"))
        .expect("内置服务规则必须是有效的 Rule 数组")
});

fn free_tag(used: &mut HashSet<String>, name: &str) -> String {
    if used.insert(name.into()) {
        return name.into();
    }
    for i in 1.. {
        let candidate = format!("wayloom-{name}-{i}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

impl Profile {
    fn service_tags(&self) -> BTreeMap<&'static str, String> {
        let mut used: HashSet<_> = self
            .nodes
            .iter()
            .map(|n| n.tag.clone())
            .chain(self.groups.iter().map(|g| g.tag.clone()))
            .collect();
        SERVICES
            .into_iter()
            .map(|name| (name, free_tag(&mut used, name)))
            .collect()
    }

    pub(crate) fn stabilize_service_rules(&mut self) {
        if self.service_groups.is_none() {
            return;
        }
        // 按旧配置解释生成标签，先固定其服务身份，再合并订阅中的同名出口。
        let names: BTreeMap<_, _> = self
            .service_tags()
            .into_iter()
            .map(|(name, tag)| (tag, format!("service:{name}")))
            .collect();
        for rule in self.local_rules.iter_mut().chain(&mut self.rules) {
            if let Some(stable) = names.get(&rule.outbound) {
                rule.outbound.clone_from(stable);
            }
        }
    }

    // 个人配置只存显式节点选择。展开时才绑定个人组，订阅可以自由更名或更新成员。
    pub(crate) fn with_services(&self) -> Result<Cow<'_, Self>> {
        let Some(pins) = &self.service_groups else {
            return Ok(Cow::Borrowed(self));
        };
        ensure!(
            pins.iter()
                .all(|(service, member)| SERVICES.contains(&service.as_str())
                    && self
                        .nodes
                        .iter()
                        .any(|n| n.tag == *member && !n.is_corplink())),
            "服务组指定的节点不存在，请重新选择"
        );
        let mut p = self.clone();
        p.service_groups = None;
        let default = self.default_selection();
        ensure!(
            default == "direct"
                || self.groups.iter().any(|g| g.tag == default)
                || self.nodes.iter().any(|n| n.tag == default),
            "所选个人出口不存在"
        );
        p.selected = Some(default.into());
        let aliases = self.service_tags();
        let mut used: HashSet<String> = self
            .nodes
            .iter()
            .map(|n| n.tag.clone())
            .chain(self.groups.iter().map(|g| g.tag.clone()))
            .collect();
        let corp = self.nodes.iter().find(|node| node.is_corplink());
        let corp_tag = corp
            .map(|n| n.tag.clone())
            .unwrap_or_else(|| free_tag(&mut used, "corplink"));
        if corp.is_none()
            && (p
                .local_rules
                .iter()
                .chain(&p.rules)
                .any(|r| r.outbound == corp_tag)
                || p.fallback == corp_tag
                || p.groups.iter().any(|g| g.outbounds.contains(&corp_tag))
                || RULES.iter().any(|r| r.outbound == "corplink"))
        {
            p.nodes.push(serde_json::from_value(serde_json::json!({
                "tag":corp_tag,"label":"飞连内网","server":"127.0.0.1","port":1080
            }))?);
        }
        let choices: Vec<String> = std::iter::once(default.to_owned())
            .chain(
                self.nodes
                    .iter()
                    .filter(|n| !n.is_corplink() && n.tag != default)
                    .map(|n| n.tag.clone()),
            )
            .collect();
        for name in SERVICES {
            let tag = &aliases[name];
            p.groups.push(Group {
                tag: tag.clone(),
                label: name.into(),
                outbounds: choices.clone(),
                selected: pins.get(name).cloned().unwrap_or_else(|| default.into()),
                url_test: None,
            });
        }
        for rule in p.local_rules.iter_mut().chain(&mut p.rules) {
            if let Some(name) = rule.outbound.strip_prefix("service:") {
                let tag = aliases
                    .get(name)
                    .ok_or_else(|| anyhow::anyhow!("未知服务组 {name}"))?;
                rule.outbound.clone_from(tag);
            }
        }
        p.rules.extend(RULES.iter().cloned().map(|mut r| {
            if r.outbound == "corplink" {
                r.outbound.clone_from(&corp_tag);
            } else if let Some(tag) = aliases.get(r.outbound.as_str()) {
                r.outbound.clone_from(tag);
            }
            r
        }));
        Ok(Cow::Owned(p))
    }

    pub(crate) fn select_service(&mut self, service: &str, node: String) -> Result<()> {
        ensure!(
            SERVICES.contains(&service) && self.service_groups.is_some(),
            "未知服务组"
        );
        let pins = self.service_groups.as_mut().unwrap();
        if node == "selected" {
            pins.remove(service);
        } else {
            ensure!(
                self.nodes.iter().any(|n| n.tag == node && !n.is_corplink()),
                "请选择已配置的公网节点"
            );
            pins.insert(service.into(), node);
        }
        Ok(())
    }
}
