use super::{Group, Profile, Rule, lan};
use anyhow::{Result, ensure};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

const SERVICES: [(&str, &str); 5] = [
    ("Anthropic", "Anthropic"),
    ("Models", "AI 模型"),
    ("Mainland", "大陆网站"),
    ("Overseas", "海外网站"),
    ("Other", "其他"),
];
const RETIRED: [(&str, &str); 3] = [
    ("General", "通用服务"),
    ("Leisure", "休闲娱乐"),
    ("Checks", "网络验证"),
];

fn service_info(name: &str) -> Option<(&'static str, &'static str)> {
    SERVICES
        .into_iter()
        .chain(RETIRED)
        .find(|&(id, label)| name == id || name == label)
}

pub(crate) fn service_label(name: &str) -> &str {
    service_info(name).map_or(name, |(_, label)| label)
}

fn service_id(name: &str) -> &str {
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
        if pins.insert(service_id(&name).to_owned(), target).is_some() {
            return Err(serde::de::Error::custom(format!(
                "服务组 {name} 重复指定出口"
            )));
        }
    }
    Ok(Some(pins))
}

impl Rule {
    pub(crate) fn service_id(&self) -> &str {
        service_id(&self.outbound)
    }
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
    pub(crate) fn service_names(&self) -> Vec<&'static str> {
        SERVICES
            .into_iter()
            .chain(RETIRED.into_iter().filter(|(id, _)| {
                self.service_groups
                    .as_ref()
                    .is_some_and(|pins| pins.contains_key(*id))
                    || self
                        .service_rules
                        .iter()
                        .flatten()
                        .any(|r| r.service_id() == *id)
            }))
            .map(|(id, _)| id)
            .collect()
    }

    pub(crate) fn import_service_rules(&mut self, rules: Vec<Rule>) {
        self.enable_service_groups();
        let tags = self.service_tags();
        let removed: Vec<_> = RETIRED
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| !rules.iter().any(|rule| rule.service_id() == *id))
            .collect();
        // 旧选择器也可能是个人出口组成员或兜底。仅替换旧配置实际生成的标签，以免改写同名节点。
        let pinned: BTreeMap<_, _> = removed
            .iter()
            .filter_map(|&id| {
                Some((
                    tags[id].as_str(),
                    self.service_groups.as_ref()?.get(id)?.clone(),
                ))
            })
            .collect();
        if let Some(node) = pinned.get(self.fallback.as_str()) {
            self.fallback.clone_from(node);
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
        for id in removed {
            let target = pinned
                .get(tags[id].as_str())
                .cloned()
                .or_else(|| self.service_default(id).map(str::to_owned))
                .or_else(|| {
                    rules
                        .last()
                        .filter(|r| r.service_id() == "Other")
                        .map(|_| self.fallback.clone())
                });
            if let Some(target) = target {
                for rule in self.routes.ordered_mut() {
                    if rule.outbound == tags[id]
                        || rule.outbound.strip_prefix("service:").map(service_id) == Some(id)
                    {
                        rule.outbound.clone_from(&target);
                    }
                }
            }
            if let Some(pins) = &mut self.service_groups {
                pins.remove(id);
            }
        }
        self.service_rules = Some(rules);
    }

    pub fn has_service_rules(&self) -> bool {
        self.service_rules
            .as_ref()
            .is_some_and(|rules| !rules.is_empty())
    }

    pub fn pending_service_migration(&self) -> bool {
        // 旧版保存分组但省略分类，表示使用当时内置的规则。新版用空数组表示尚未导入。
        self.service_groups.is_some() && self.service_rules.is_none()
    }

    pub(crate) fn enable_service_groups(&mut self) {
        if self.service_groups.is_none() {
            let previous = self.default_selection().to_owned();
            self.service_groups = Some(BTreeMap::new());
            self.service_rules.get_or_insert_with(Vec::new);
            if self.default_selection() != previous {
                self.selected = Some(previous);
            }
        }
    }

    pub(crate) fn service_tags(&self) -> BTreeMap<&'static str, String> {
        let mut used: HashSet<_> = self
            .nodes
            .iter()
            .map(|n| n.tag.clone())
            .chain(self.groups.iter().map(|g| g.tag.clone()))
            .collect();
        SERVICES
            .into_iter()
            .chain(RETIRED)
            .map(|(name, _)| (name, free_tag(&mut used, name)))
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
        for rule in self.routes.ordered_mut() {
            if let Some(stable) = names.get(&rule.outbound) {
                rule.outbound.clone_from(stable);
            }
        }
    }

    pub(crate) fn overseas_groups(&self) -> Vec<&str> {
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

    pub(crate) fn is_service_outlet(&self, service: &str, tag: &str) -> bool {
        tag == "direct"
            || self.nodes.iter().any(|n| n.tag == tag && !n.is_corplink())
            || (service == "Overseas" && self.overseas_groups().contains(&tag))
    }

    pub(crate) fn service_default(&self, name: &str) -> Option<&str> {
        // 有地区分类时，未指定出口的产品仍应先匹配，以免被地区规则或 Other 接管。
        self.service_rules
            .as_ref()?
            .last()
            .filter(|r| r.service_id() == "Other")?;
        Some(match name {
            "Mainland" => "direct",
            "Overseas" => self
                .overseas_groups()
                .first()
                .copied()
                .or_else(|| {
                    self.nodes
                        .iter()
                        .find(|n| !n.is_corplink())
                        .map(|n| n.tag.as_str())
                })
                .unwrap_or("direct"),
            _ => &self.fallback,
        })
    }

    pub(crate) fn service_target<'a>(
        &'a self,
        name: &str,
        aliases: &'a BTreeMap<&str, String>,
    ) -> Option<&'a str> {
        let pins = self.service_groups.as_ref()?;
        if pins.contains_key(name) {
            aliases.get(name).map(String::as_str)
        } else {
            self.service_default(name)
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
                    service_info(&rule.outbound).is_some()
                        && matches!(rule.action.as_deref(), None | Some("route"))
                        && rule.corplink_rules_tag.is_none(),
                    "第 {} 条必须指定服务名称，直连在服务出口中设置，拒绝在个人规则中设置",
                    i + 1
                );
                match rule.service_id() {
                    "Other" => {
                        ensure!(
                            i + 1 == rules.len()
                                && !rule.has_conditions()
                                && rule.no_resolve.is_none(),
                            "「其他」必须是分类文件末尾唯一一条无条件的兜底规则"
                        );
                        continue;
                    }
                    "Mainland" | "Overseas" => regional = true,
                    _ => ensure!(!regional, "产品分类必须排在地区分类之前"),
                }
                rule.validate_conditions(i + 1)?;
                for tag in &rule.rule_set {
                    ensure!(
                        crate::rule_data::bundled_contents(tag).is_some(),
                        "当前安装包缺少系统规则集 {tag}，请先升级 Wayloom"
                    );
                }
            }
            ensure!(
                !regional || rules.last().is_some_and(|r| r.service_id() == "Other"),
                "地区分类需要末尾的「其他」规则"
            );
        }
        let Some(pins) = &self.service_groups else {
            return Ok(Cow::Borrowed(self));
        };
        ensure!(
            pins.iter()
                .all(|(name, outlet)| service_info(name).is_some()
                    && self.is_service_outlet(name, outlet)),
            "服务出口必须是直连或非飞连节点，海外网站也可使用个人出口组"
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
                || p.groups.iter().any(|g| g.outbounds.contains(&corp_tag)))
        {
            p.nodes.push(serde_json::from_value(serde_json::json!({
                "tag":corp_tag,"label":"飞连内网","server":"127.0.0.1","port":1080
            }))?);
        }
        for (name, outlet) in pins {
            p.groups.push(Group {
                tag: aliases[name.as_str()].clone(),
                label: service_label(name).to_owned(),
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
                    .get(service_id(name))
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
            if rule.service_id() == "Other" {
                p.fallback = target.into();
            } else {
                record_service(index, rule.service_id(), true);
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
            self.service_target(rule.service_id(), aliases)
                .map(|target| (rule, target))
        })
    }

    pub(crate) fn select_service(&mut self, service: &str, node: String) -> Result<()> {
        let service = service_id(service);
        ensure!(
            self.service_names().contains(&service) && self.service_groups.is_some(),
            "未知服务组"
        );
        ensure!(
            node.is_empty() || self.is_service_outlet(service, &node),
            "请选择可用的服务出口"
        );
        let pins = self.service_groups.as_mut().unwrap();
        if node.is_empty() {
            pins.remove(service);
        } else {
            pins.insert(service.into(), node);
        }
        Ok(())
    }
}
