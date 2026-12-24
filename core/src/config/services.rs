use super::{Group, Profile, Rule, lan};
use crate::rule_data::Service;
use anyhow::{Result, ensure};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

const LEGACY_SERVICES: [(&str, &str); 5] = [
    ("Anthropic", "A社分流"),
    ("Models", "AI模型"),
    ("Mainland", "大陆网站"),
    ("Overseas", "海外网站"),
    ("Other", "其他流量"),
];
const RETIRED: [(&str, &str); 3] = [("General", "通用服务"), ("Leisure", "休闲娱乐"), ("Checks", "网络验证")];

fn service_info(name: &str) -> Option<(&'static str, &'static str)> {
    let name = match name {
        "AI 模型" => "Models",
        "其他" | "其他默认" => "Other",
        name => name,
    };
    LEGACY_SERVICES
        .into_iter()
        .chain(RETIRED)
        .find(|&(id, label)| name == id || name == label)
}

pub(crate) fn service_label(name: &str) -> &str {
    service_info(name).map_or(name, |(_, label)| label)
}

fn legacy_id(name: &str) -> &str {
    service_info(name).map_or(name, |(id, _)| id)
}

pub(super) fn read_pins<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<BTreeMap<String, String>>, D::Error> {
    use serde::Deserialize;
    let Some(raw) = Option::<BTreeMap<String, String>>::deserialize(de)? else {
        return Ok(None);
    };
    let mut pins = BTreeMap::new();
    for (name, target) in raw {
        if pins.insert(legacy_id(&name).to_owned(), target).is_some() {
            return Err(serde::de::Error::custom(format!(
                "服务组 {name} 重复指定出口"
            )));
        }
    }
    Ok(Some(pins))
}

pub(crate) fn resolve_service_id<'a>(services: &'a [Service], name: &'a str) -> &'a str {
    services.iter()
        .find(|s| s.id == name || s.label == name)
        .map_or_else(|| legacy_id(name), |s| s.id.as_str())
}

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
    pub(crate) fn service_names(&self) -> Vec<&str> {
        if let Some(pack) = &self.rule_pack {
            return pack.services.iter().map(|s|s.id.as_str()).collect();
        }
        LEGACY_SERVICES.into_iter().map(|(id, _)| id).collect()
    }

    pub(crate) fn service_label<'a>(&'a self, name: &'a str) -> &'a str {
        self.rule_pack.iter().flat_map(|p|&p.services)
            .find(|s|s.id==name).map_or_else(||service_label(name), |s|&s.label)
    }

    pub(crate) fn service_id<'a>(&'a self, name: &'a str) -> &'a str {
        let services = self.rule_pack.as_ref().map_or(&[][..], |pack| pack.services.as_slice());
        resolve_service_id(services, name)
    }

    fn service_known(&self, name: &str) -> bool {
        let id = self.service_id(name);
        self.service_names().contains(&id) || RETIRED.iter().any(|(old, _)| *old == id)
    }

    pub(crate) fn service_pin(&self, id: &str) -> Option<&String> {
        let pins = self.service_groups.as_ref()?;
        pins.get(id).or_else(|| {
            pins.iter().find(|(key, _)| self.service_id(key) == id).map(|(_, value)| value)
        })
    }

    pub(crate) fn import_service_rules(&mut self, rules: Vec<Rule>) {
        self.replace_service_rules(rules, Vec::new());
    }

    pub(crate) fn install_rule_pack(
        &mut self,
        next: Option<crate::rule_data::Selection>,
        rules: Vec<Rule>,
    ) {
        let removed = self.service_names().into_iter().filter(|id| {
            !match &next {
                Some(pack) => pack.services.iter().any(|s| s.id == *id),
                None => LEGACY_SERVICES.iter().any(|(name, _)| id == name),
            }
        }).map(str::to_owned).collect();
        // 必须先按原版的标签和出口处理下线服务。回退到更早的规则包也走同一逻辑。
        self.stabilize_service_rules();
        self.replace_service_rules(rules, removed);
        self.rule_pack = next;
    }

    fn replace_service_rules(&mut self, rules: Vec<Rule>, removed_groups: Vec<String>) {
        self.upgrade_service_policy();
        let had_default = self.service_default("Other").is_some() && self.service_groups.is_some();
        self.enable_service_groups();
        let tags = self.service_tags().into_iter().map(|(name,tag)|(name.to_owned(),tag)).collect::<BTreeMap<_,_>>();
        let removed: Vec<_> = RETIRED
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| !rules.iter().any(|rule| self.service_id(&rule.outbound) == *id))
            .chain(removed_groups.iter().map(String::as_str))
            .collect();
        // 旧选择器也可能是个人出口组成员或兜底。仅替换旧配置实际生成的标签，以免改写同名节点。
        let pinned: BTreeMap<_, _> = removed
            .iter()
            .filter_map(|&id| {
                Some((
                    tags[id].as_str(),
                    self.service_pin(id)?.clone(),
                ))
            })
            .collect();
        if let Some(node) = pinned.get(self.fallback.as_str()) {
            self.fallback.clone_from(node);
        }
        if let Some(policy) = &mut self.service_policy {
            for outlet in [&mut policy.address_lookup, &mut policy.preserved_outlet].into_iter().flatten() {
                if let Some(target) = pinned.get(outlet.as_str()) {
                    outlet.clone_from(target);
                }
            }
            if let Some(selections) = &mut self.service_groups {
                for outlet in selections.values_mut() {
                    if let Some(target) = pinned.get(outlet.as_str()) {
                        outlet.clone_from(target);
                    }
                }
            }
        }
        if let Some(selected) = &mut self.selected && let Some(node) = pinned.get(selected.as_str()) {
            selected.clone_from(node);
        }
        for group in &mut self.groups {
            if let Some(node) = pinned.get(group.selected.as_str()) {
                group.selected.clone_from(node);
            }
            if group
                .outbounds
                .iter()
                .any(|tag| pinned.contains_key(tag.as_str()))
            {
                let mut seen = HashSet::new();
                group.outbounds.retain_mut(|tag| {
                    if let Some(node) = pinned.get(tag.as_str()) {
                        tag.clone_from(node);
                    }
                    seen.insert(tag.clone())
                });
            }
        }
        let services = self.rule_pack.as_ref().map_or(&[][..], |p| p.services.as_slice());
        for id in removed {
            let target = pinned
                .get(tags[id].as_str())
                .cloned()
                .or_else(|| self.service_default(id).map(str::to_owned));
            if let Some(target) = target {
                for rule in self.routes.ordered_mut() {
                    if rule.outbound == tags[id]
                        || rule.outbound.strip_prefix("service:").map(|s| resolve_service_id(services, s)) == Some(id)
                    {
                        rule.outbound.clone_from(&target);
                    }
                }
            }
            if let Some(pins) = &mut self.service_groups {
                pins.retain(|key, _| resolve_service_id(services, key) != id);
            }
        }
        self.service_rules = Some(rules);
        self.clear_unused_preserved_outlet();
        if !had_default {
            self.initialize_service_policy();
        }
    }

    fn has_catalog_default(&self) -> bool {
        self.service_rules.as_ref().and_then(|rules| rules.last()).is_some_and(|r| self.service_id(&r.outbound) == "Other")
    }

    pub(crate) fn initialize_service_policy(&mut self) {
        if self.has_catalog_default() && self.service_groups.is_some() && self.service_policy.is_none() {
            if self.service_pin("Mainland").is_none() {
                self.service_groups.as_mut().unwrap().insert("Mainland".into(), "direct".into());
            }
            self.service_policy = Some(Default::default());
        }
    }

    pub(crate) fn upgrade_service_policy(&mut self) -> bool {
        let Some(pins) = self.service_groups.as_ref() else { return false };
        // 没有分类兜底时，Other 只是个人规则可引用的独立选择器。
        if self.service_policy.is_some() || !self.has_catalog_default() {
            return false;
        }
        let other = self.service_pin("Other").cloned();
        let Some(alias) = self.service_tags().get("Other").cloned() else { return false };
        let previous = other.as_ref().filter(|_| self.fallback == alias).unwrap_or(&self.fallback).clone();
        let fallback = other.as_ref().unwrap_or(&previous).clone();
        let mut policy = super::ServicePolicy::default();
        let mut next = BTreeMap::new();
        for (key, value) in pins {
            if next.insert(self.service_id(key).to_owned(), value.clone()).is_some() {
                // 保留冲突的原文，由服务校验报告重复出口。
                return false;
            }
        }
        next.remove("Other");
        next.entry("Mainland".into()).or_insert_with(|| "direct".into());
        // 从原清单计算每组的实际出口，先保留不同去向，再把原 Other 出口提升为策略兜底。
        for id in self.service_names().into_iter().chain(RETIRED.map(|(id, _)| id)) {
            if id == "Other" || next.contains_key(id) { continue }
            if let Some(target) = self.service_default(id) {
                let target = if target == alias { &previous } else { target };
                if target != fallback {
                    next.insert(id.into(), target.into());
                    if !self.is_service_outlet(target) {
                        policy.preserved_outlet = Some(target.into());
                    }
                }
            }
        }
        if previous != fallback {
            policy.address_lookup = Some(previous);
        }
        if let Some(outlet) = other {
            // 个人组可以引用旧 Other 选择器。移除它时保留成员指向，并避开与真实节点同名的标签。
            for group in &mut self.groups {
                if group.selected == alias { group.selected.clone_from(&outlet); }
                if group.outbounds.contains(&alias) {
                    let mut seen = HashSet::new();
                    group.outbounds.retain_mut(|tag| {
                        if *tag == alias { tag.clone_from(&outlet); }
                        seen.insert(tag.clone())
                    });
                }
            }
        }
        self.fallback = fallback;
        self.service_groups = Some(next);
        self.service_policy = Some(policy);
        true
    }

    pub fn has_service_rules(&self) -> bool {
        self.service_rules
            .as_ref()
            .is_some_and(|rules| !rules.is_empty())
    }

    pub(crate) fn enable_service_groups(&mut self) {
        if self.service_groups.is_none() {
            let previous = self.default_selection().to_owned();
            self.service_groups = Some(BTreeMap::new());
            self.service_rules.get_or_insert_with(Vec::new);
            if self.default_selection() != previous {
                self.selected = Some(previous);
            }
            self.initialize_service_policy();
        }
    }

    pub(crate) fn service_tags(&self) -> BTreeMap<&str, String> {
        let mut used: HashSet<_> = self
            .nodes
            .iter()
            .map(|n| n.tag.clone())
            .chain(self.groups.iter().map(|g| g.tag.clone()))
            .collect();
        self.service_names().into_iter()
            .chain(RETIRED.into_iter().map(|(name,_)|name))
            .map(|name| (name, free_tag(&mut used, name)))
            .collect()
    }

    pub(crate) fn stabilize_service_rules(&mut self) {
        if self.service_groups.is_none() {
            return;
        }
        // 按当前配置解释生成标签，先固定其服务身份，再合并订阅中的同名出口。
        let names: BTreeMap<_, _> = self
            .service_tags()
            .into_iter()
            .map(|(name, tag)| (tag, format!("service:{name}")))
            .collect();
        for rule in self.routes.ordered_mut() {
            if let Some(stable) = names.get(&rule.outbound) {
                rule.outbound.clone_from(stable);
            }
        }
    }

    pub(crate) fn service_outlet_groups(&self) -> Vec<&str> {
        let mut public: HashSet<_> = self
            .nodes
            .iter()
            .filter(|n| !n.is_corplink())
            .map(|n| n.tag.as_str())
            .collect();
        public.insert("direct");
        // 按层加入所有成员均为个人出口的组，为外层服务选择器留一层。
        for _ in 1..super::MAX_GROUP_DEPTH {
            let ready: Vec<_> = self
                .groups
                .iter()
                .filter(|g| {
                    !public.contains(g.tag.as_str())
                        && !g.outbounds.is_empty()
                        && g.outbounds.iter().all(|t| public.contains(t.as_str()))
                })
                .map(|g| g.tag.as_str())
                .collect();
            if ready.is_empty() {
                break;
            }
            public.extend(ready);
        }
        self.groups
            .iter()
            .map(|g| g.tag.as_str())
            .filter(|tag| public.contains(tag))
            .collect()
    }

    fn personal_service_outlets(&self) -> impl Iterator<Item = &str> {
        self.service_outlet_groups().into_iter().chain(
            self.nodes
                .iter()
                .filter(|node| !node.is_corplink())
                .map(|node| node.tag.as_str()),
        )
    }

    pub(crate) fn service_outlets(&self) -> impl Iterator<Item = &str> {
        std::iter::once("direct").chain(self.personal_service_outlets())
    }

    pub(crate) fn is_service_outlet(&self, tag: &str) -> bool {
        self.service_outlets().any(|outlet| outlet == tag)
    }

    pub(crate) fn service_default(&self, name: &str) -> Option<&str> {
        let name = self.service_id(name);
        // 有地区分类时，未指定出口的产品仍应先匹配，以免被地区规则或 Other 接管。
        let rules = self.service_rules.as_ref()?;
        if RETIRED.iter().any(|(id, _)| *id == name)
            && !rules.iter().any(|rule| self.service_id(&rule.outbound) == name)
        {
            // 曾经未启用的个人引用继续跳过，只有明确的出口才需要接续。
            return None;
        }
        rules.last().filter(|r| self.service_id(&r.outbound) == "Other")?;
        if self.service_policy.is_some() {
            return Some(&self.fallback);
        }
        Some(match name {
            "Mainland" => "direct",
            "Overseas" => self.personal_service_outlets().next().unwrap_or("direct"),
            _ => &self.fallback,
        })
    }

    pub(crate) fn service_target<'a>(
        &'a self,
        name: &str,
        aliases: &'a BTreeMap<&str, String>,
    ) -> Option<&'a str> {
        self.service_groups.as_ref()?;
        let name = self.service_id(name);
        if let Some(outlet) = self.service_pin(name) {
            if self.is_preserved_outlet(outlet) {
                return Some(outlet);
            }
            aliases.get(name).map(String::as_str)
        } else {
            self.service_default(name)
        }
    }

    pub(crate) fn is_preserved_outlet(&self, outlet: &str) -> bool {
        self.service_policy.as_ref().and_then(|p| p.preserved_outlet.as_deref()) == Some(outlet)
    }

    fn clear_unused_preserved_outlet(&mut self) {
        if let Some(tag) = self.service_policy.as_ref().and_then(|p| p.preserved_outlet.as_ref())
            && (self.is_service_outlet(tag) || !self.service_groups.iter().flat_map(|pins| pins.values()).any(|v| v == tag))
        {
            self.service_policy.as_mut().unwrap().preserved_outlet = None;
        }
    }

    pub(crate) fn with_services(&self) -> Result<Cow<'_, Self>> {
        self.expand_services(|_, _, _| {})
    }

    pub(crate) fn expand_services(
        &self,
        mut record_service: impl FnMut(usize, &str, bool),
    ) -> Result<Cow<'_, Self>> {
        if let Some(rules) = &self.service_rules {
            let mut regional = false;
            for (i, rule) in rules.iter().enumerate() {
                ensure!(
                    self.service_known(&rule.outbound)
                        && matches!(rule.action.as_deref(), None | Some("route"))
                        && rule.corplink_rules_tag.is_none(),
                    "第 {} 条必须指定服务名称，直连在服务出口中设置，拒绝在个人规则中设置",
                    i + 1
                );
                match self.service_id(&rule.outbound) {
                    "Other" => {
                        ensure!(
                            i + 1 == rules.len()
                                && !rule.has_conditions()
                                && rule.no_resolve.is_none(),
                            "「其他流量」必须是分类文件末尾唯一一条无条件的兜底规则"
                        );
                        continue;
                    }
                    "Mainland" | "Overseas" => regional = true,
                    _ => ensure!(!regional, "产品分类必须排在地区分类之前"),
                }
                rule.validate_conditions(i + 1)?;
                for tag in &rule.rule_set {
                    ensure!(
                        self.rule_pack.as_ref().map_or_else(|| crate::rule_data::legacy_tag(tag), |p|p.tags.contains(tag)),
                        "当前规则包缺少系统规则集 {tag}，请导入匹配版本"
                    );
                }
            }
            ensure!(
                !regional || rules.last().is_some_and(|r| self.service_id(&r.outbound) == "Other"),
                "地区分类需要末尾的「其他流量」规则"
            );
        }
        let Some(pins) = &self.service_groups else {
            return Ok(Cow::Borrowed(self));
        };
        ensure!(
            pins.iter()
                .all(|(name, outlet)| self.service_known(name)
                    && (self.is_service_outlet(outlet) || self.is_preserved_outlet(outlet))),
            "请选择直连、非飞连节点或可用的个人出口组"
        );
        let mut p = self.clone();
        p.service_groups = None;
        p.service_rules = None;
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
            && (p.routes.ordered().any(|r| r.outbound == corp_tag)
                || p.fallback == corp_tag
                || self.rule_lookup_outlet() == corp_tag || pins.values().any(|outlet| outlet == &corp_tag)
                || p.groups.iter().any(|g| g.outbounds.contains(&corp_tag)))
        {
            p.nodes.push(serde_json::from_value(serde_json::json!({
                "tag":corp_tag,"label":"飞连内网","server":"127.0.0.1","port":1080
            }))?);
        }
        let mut pinned = HashSet::new();
        for (key, outlet) in pins {
            let name = self.service_id(key);
            ensure!(pinned.insert(name), "服务组 {name} 重复指定出口");
            if self.is_preserved_outlet(outlet) { continue }
            p.groups.push(Group {
                tag: aliases[name].clone(),
                label: self.service_label(name).to_owned(),
                outbounds: vec![outlet.clone()],
                selected: outlet.clone(),
                url_test: None,
            });
        }
        let targets: BTreeMap<_, _> = aliases
            .iter()
            .map(|(name, tag)| (tag.as_str(), (*name, self.service_target(name, &aliases))))
            .collect();
        for (index, rule) in p.routes.ordered_mut().enumerate() {
            if let Some(name) = rule.outbound.strip_prefix("service:") {
                let tag = aliases
                    .get(self.service_id(name))
                    .ok_or_else(|| anyhow::anyhow!("未知服务组 {name}"))?;
                rule.outbound.clone_from(tag);
            }
            if let Some((_, None)) = targets.get(rule.outbound.as_str()) {
                ensure!(
                    matches!(rule.action.as_deref(), None | Some("route")),
                    "第 {} 条规则的动作与服务出口不匹配",
                    index + 1
                );
                rule.validate_conditions(index + 1)?;
            }
        }
        // 只有既未指定出口又没有分类默认出口的服务才跳过匹配。
        let mut index = 0;
        for list in [
            &mut p.routes.personal,
            &mut p.routes.internal,
            &mut p.routes.ordinary,
            &mut p.routes.system,
        ] {
            list.retain_mut(|rule| {
                if let Some((name, target)) = targets.get(rule.outbound.as_str()) {
                    let Some(target) = target else { return false };
                    record_service(index, name, false);
                    rule.outbound = (*target).to_owned();
                }
                index += 1;
                true
            });
        }
        if self.service_default("Other").is_some() {
            // 地区与兜底只接管公网，个人规则、飞连及用户选用的模板仍然优先。
            p.routes.system.push(lan::SERVICE_PRIVATE.clone());
            index += 1;
        }
        for (rule, target) in self.service_routes(&aliases) {
            if self.service_id(&rule.outbound) == "Other" {
                p.fallback = target.into();
            } else {
                record_service(index, self.service_id(&rule.outbound), true);
                index += 1;
                p.routes.system.push(Rule {
                    outbound: target.into(),
                    ..rule.clone()
                });
            }
        }
        Ok(Cow::Owned(p))
    }

    pub(crate) fn service_routes<'a>(
        &'a self,
        aliases: &'a BTreeMap<&str, String>,
    ) -> impl DoubleEndedIterator<Item = (&'a Rule, &'a str)> {
        self.service_rules.iter().flatten().filter_map(move |rule| {
            self.service_target(&rule.outbound, aliases)
                .map(|target| (rule, target))
        })
    }

    pub(crate) fn select_service(&mut self, service: &str, node: String) -> Result<()> {
        let services = self.rule_pack.as_ref().map_or(&[][..], |p| p.services.as_slice());
        let service = resolve_service_id(services, service);
        ensure!(
            self.service_names().contains(&service) && self.service_groups.is_some(),
            "未知服务组"
        );
        ensure!(
            node.is_empty() || self.is_service_outlet(&node),
            "请选择可用的服务出口"
        );
        let pins = self.service_groups.as_mut().unwrap();
        pins.retain(|key, _| resolve_service_id(services, key) != service);
        if !node.is_empty() {
            pins.insert(service.into(), node);
        }
        self.clear_unused_preserved_outlet();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_and_personal_rules_resolve_current_and_retired_labels() -> Result<()> {
        let mut profile: Profile = serde_json::from_str(crate::config::DEFAULT_PROFILE)?;
        let mut selection = crate::rule_data::test_selection();
        // 只测试服务元数据的名称解析，无需发布新版本。
        selection.services.push(Service { id: "Search".into(), label: "搜索服务".into() });
        profile.rule_pack = Some(selection);
        profile.service_groups = Some(serde_json::from_value(json!({
            "搜索服务":"direct", "通用服务":"direct"
        }))?);
        profile.routes.personal = serde_json::from_value(json!([
            {"domain":["query.test"], "outbound":"service:搜索服务"}
        ]))?;
        profile.import_service_rules(serde_json::from_value(json!([
            {"domain":["legacy.test"], "outbound":"通用服务"},
            {"domain":["search.test"], "outbound":"搜索服务"},
            {"outbound":"其他默认"}
        ]))?);
        let expanded = profile.with_services()?;
        assert_eq!(expanded.routes.personal[0].outbound, "Search");
        let rules = &expanded.routes.system;
        assert_eq!(rules[rules.len()-2].outbound, "General");
        assert_eq!(rules.last().unwrap().outbound, "Search");
        drop(expanded);
        profile.select_service("搜索服务", "direct".into())?;
        let pins = profile.service_groups.as_ref().unwrap();
        assert!(pins.contains_key("Search") && !pins.contains_key("搜索服务"));
        Ok(())
    }
}
