use crate::{Profile, config};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PanelEdit {
    Dns(Option<config::DnsUpstream>),
    Changes {
        tun: Option<bool>,
        system_proxy: Option<bool>,
        selected: Option<String>,
        #[serde(rename = "final")]
        fallback: Option<String>,
        mode: Option<config::RoutingMode>,
        #[serde(default)]
        group_selections: BTreeMap<String, String>,
        #[serde(default)]
        service_selections: BTreeMap<String, String>,
        #[serde(default)]
        enable_service_groups: bool,
    },
    SaveCorpRules(crate::corplink::CorpEdit),
    UpdateRules(crate::rule_update::Update),
    ImportSystemRules(Vec<config::Rule>),
    SaveSystemRules { base: String, rules: Vec<config::Rule> },
    CopyCorpRule {
        field: String,
        value: String,
    },
    Replace {
        base: String,
        text: String,
    },
}

impl PanelEdit {
    #[cfg(any(windows, test))]
    pub(crate) fn merge_personal(self, ctl: &crate::Controller) -> Result<Profile> {
        self.merge_document(ctl, false)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn merge_document(self, ctl: &crate::Controller, restore_catalog: bool) -> Result<Profile> {
        self.merge_files(ctl, &ctl.stored_files()?, restore_catalog)
    }

    pub(crate) fn merge_files(self, ctl: &crate::Controller, files: &crate::service_file::ProfileFiles, restore_catalog: bool) -> Result<Profile> {
        if let Self::UpdateRules(change) = self {
            let candidate = files.update_rules(change)?;
            ctl.validate_personal_with_corp(&candidate)?;
            return Ok(candidate);
        }
        if let Self::SaveSystemRules { base, rules } = self {
            return files.edit_catalog(&base, rules);
        }
        let Self::Replace { base, text } = self else {
            return self.merge(&files.resolved_personal()?);
        };
        ensure!(
            base == files.personal || base == files.personal.trim_start_matches('\u{feff}')
                || base == files.resolved_personal()?,
            crate::desktop::Failure::new(
                "profile_conflict",
                "配置已被其他入口修改，请重新读取后合并编辑"
            )
        );
        let mut p: Profile = serde_json::from_str(&files.resolve(&text)?)?;
        p.rule_pack = files.installed_rule_pack()?;
        p.stabilize_service_rules();
        if !restore_catalog || p.service_rules.is_none() {
            let retained = files.retained_rules()?;
            ensure!(p.service_rules.as_ref().is_none_or(|rules| rules == &retained),
                    "请在「系统服务」编辑 system-rules.json");
            p.service_rules = Some(retained);
        }
        ensure!(p.routes.internal.is_empty(), "请在「飞连内网」编辑 corplink-rules.json");
        ensure!(restore_catalog || p.tun_checks.company_url.is_none(),
                "请在「飞连内网」的 corplink-rules.json 中设置 tun_checks.company_url");
        p.tun_checks.company_url = None;
        p.upgrade_service_policy();
        ctl.validate_personal_with_corp(&p)?;
        Ok(p)
    }

    pub(crate) fn merge(self, current: &str) -> Result<Profile> {
        match self {
            Self::Dns(dns) => {
                let mut p: Profile = serde_json::from_str(current)?;
                p.dns = dns;
                Ok(p)
            }
            Self::ImportSystemRules(rules) => {
                ensure!(!rules.is_empty(), "服务分类文件为空");
                let mut p: Profile = serde_json::from_str(current)?;
                p.import_service_rules(rules);
                Ok(p)
            }
            Self::SaveSystemRules { .. } | Self::UpdateRules(_) => anyhow::bail!("保存系统服务规则需要原始文件版本"),
            Self::SaveCorpRules(_) => anyhow::bail!("独立内网规则需要由配置保存事务处理"),
            Self::CopyCorpRule { field, value } => {
                let mut p: Profile = serde_json::from_str(current)?;
                p.copy_corp_rule(&field, value)?;
                Ok(p)
            }
            Self::Changes {
                tun,
                system_proxy,
                selected,
                fallback,
                mode,
                group_selections,
                service_selections,
                enable_service_groups,
            } => {
                let mut p: Profile = serde_json::from_str(current)?;
                p.upgrade_service_policy();
                if let Some(v) = tun {
                    p.tun = v;
                }
                if let Some(v) = system_proxy {
                    p.system_proxy = v;
                }
                if let Some(v) = selected {
                    p.selected = Some(v);
                }
                if let Some(outlet) = fallback {
                    ensure!(p.is_service_outlet(&outlet), "请选择可用的规则默认出口");
                    p.fallback = outlet;
                    if let Some(source) = &mut p.subscription
                        && source.template == crate::imports::Template::Original
                    {
                        source.local_fallback = true;
                    }
                    if let Some(policy) = &mut p.service_policy {
                        policy.address_lookup = None;
                    }
                }
                if enable_service_groups {
                    p.enable_service_groups();
                }
                if let Some(mode) = mode {
                    p.mode = mode;
                }
                for (tag, selection) in group_selections {
                    let group = p
                        .groups
                        .iter_mut()
                        .find(|g| g.tag == tag)
                        .with_context(|| format!("节点组 {tag} 已改变，请重新读取设置"))?;
                    ensure!(group.url_test.is_none(), "出口组 {tag} 由内核自动测速选择");
                    group.selected = selection;
                }
                for (service, node) in service_selections {
                    p.select_service(&service, node)?;
                }
                Ok(p)
            }
            Self::Replace { .. } => anyhow::bail!("替换个人配置需要原始配置文件"),
        }
    }
}

pub(crate) fn change_password(
    profile: &mut Profile,
    tag: &str,
    expected: &str,
    value: Option<&str>,
) -> Result<()> {
    let node = profile
        .nodes
        .iter_mut()
        .find(|n| n.tag == tag && n.requires_secret())
        .context("请先选择需要认证的节点")?;
    ensure!(
        node.endpoint_key()? == expected,
        crate::desktop::Failure::new("endpoint_changed", "节点端点已变化，请重新读取并确认")
    );
    ensure!(value.is_none_or(|v| !v.is_empty()), "请填写节点密码或 UUID");
    node.password = value.map(str::to_owned);
    // 允许逐个补填密码。运行中的服务在用户应用完整配置时一起更新。
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dns_edit_changes_only_the_upstream_and_can_restore_the_default() -> Result<()> {
        let mut current = config::DEFAULT_PROFILE.to_owned();
        let original: Profile = serde_json::from_str(&current)?;
        for dns in [
            json!({"type":"udp","server":"2001:db8::53"}),
            json!({"type":"https","server":"1.1.1.1"}),
            json!({"type":"local"}),
            serde_json::Value::Null,
        ] {
            let edit: PanelEdit = serde_json::from_value(json!({"dns":dns}))?;
            let updated = edit.merge(&current)?;
            updated.validate()?;
            current = serde_json::to_string(&updated)?;
            let saved: Profile = serde_json::from_str(&current)?;
            let expected = if dns.is_null() {
                json!({"type":"udp","server":"223.5.5.5"})
            } else {
                dns
            };
            assert_eq!(saved.dns_upstream(), expected);
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&current)?,
            json!(original)
        );
        let invalid = json!({"dns":{"type":"udp","server":"invalid"}});
        assert!(serde_json::from_value::<PanelEdit>(invalid).is_err());
        Ok(())
    }

    #[test]
    fn rule_default_changes_only_inherited_services() -> Result<()> {
        let rules = serde_json::from_str(config::PUBLISHED_SERVICE_RULES.as_str())?;
        let mut doc: serde_json::Value = serde_json::from_str(config::DEFAULT_PROFILE)?;
        doc["nodes"] = json!([{"tag":"Miya","server":"192.0.2.1","port":1080}]);
        doc["groups"] = json!([{"tag":"MiyaIP","outbounds":["Miya"],"selected":"Miya"}]);
        doc["selected"] = json!("Miya");
        let mut p = PanelEdit::ImportSystemRules(rules).merge(&doc.to_string())?;
        p.select_service("Models", "direct".into())?;
        let changes = |p: &Profile, edit| -> Result<Profile> {
            serde_json::from_value::<PanelEdit>(json!({"changes":edit}))?.merge(&serde_json::to_string(p)?)
        };
        assert!(changes(&p, json!({"final":"missing"})).is_err());
        let mut applied = changes(&p, json!({"final":"MiyaIP","mode":"rule"}))?;
        applied.validate()?;
        let original = applied.clone();
        let aliases = original.service_tags();
        for (name, target) in [("Mainland","Mainland"), ("Models","Models"), ("Anthropic","MiyaIP"),
                               ("Overseas","MiyaIP"), ("Other","MiyaIP")] {
            assert_eq!(applied.service_target(name, &aliases), Some(target));
        }
        let expanded = applied.with_services()?;
        assert_eq!(expanded.fallback, "MiyaIP");
        assert_eq!(expanded.default_selection(), "Miya");
        assert!(expanded.groups.iter().filter(|g| matches!(g.tag.as_str(), "Models" | "Mainland")).all(|g| g.selected == "direct"));
        applied.select_service("Mainland", String::new())?;
        let rules = applied.service_rules.clone().unwrap();
        applied.import_service_rules(rules);
        assert_eq!(applied.service_target("Mainland", &aliases), Some("MiyaIP"));
        let customized = changes(&applied, json!({"service_selections":{"Overseas":"MiyaIP","其他流量":"direct"}}))?;
        customized.validate()?;
        assert_eq!(customized.fallback, "MiyaIP");
        assert_eq!(customized.rule_lookup_outlet(), "MiyaIP");
        assert_eq!(customized.service_target("Anthropic", &aliases), Some("MiyaIP"));
        let expanded = customized.with_services()?;
        assert_eq!(expanded.fallback, "Other");
        assert_eq!(expanded.groups.iter().find(|g| g.tag == "Other").unwrap().selected, "direct");

        let switched = changes(&customized, json!({"final":"direct"}))?;
        assert_eq!(switched.service_default("Overseas"), Some("direct"));
        assert_eq!(switched.service_target("Anthropic", &aliases), Some("direct"));
        assert_eq!(switched.service_groups.as_ref().unwrap()["Overseas"], "MiyaIP");
        assert_eq!(switched.service_target("Other", &aliases), Some("Other"));

        let inherited = changes(&switched, json!({"service_selections":{"Overseas":"","Other":""}}))?;
        let restored = changes(&inherited, json!({"final":"MiyaIP"}))?;
        restored.validate()?;
        assert_eq!(restored.service_target("Overseas", &aliases), Some("MiyaIP"));
        assert_eq!(restored.with_services()?.fallback, "MiyaIP");
        Ok(())
    }

    #[test]
    fn published_system_rules_only_apply_after_import_and_survive_reload() -> Result<()> {
        let fresh: Profile = serde_json::from_str(config::DEFAULT_PROFILE)?;
        assert!(
            !fresh.has_service_rules()
                && fresh.with_services()?.routes.system.is_empty()
        );
        let rules: Vec<config::Rule> = serde_json::from_str(config::PUBLISHED_SERVICE_RULES.as_str())?;
        let imported = serde_json::from_value::<PanelEdit>(json!({"import_system_rules":rules}))?
            .merge(config::DEFAULT_PROFILE)?;
        let reloaded: Profile = serde_json::from_slice(&serde_json::to_vec(&imported)?)?;
        reloaded.validate()?;
        assert!(reloaded.service_rules.as_deref() == Some(rules.as_slice()));
        assert!(reloaded.nodes.is_empty() && reloaded.groups.is_empty());
        assert_eq!(reloaded.service_groups.as_ref().unwrap(), &BTreeMap::from([("Mainland".into(), "direct".into())]));
        assert!(reloaded.routes.ordered().next().is_none());
        assert_eq!(reloaded.fallback, fresh.fallback);
        let defaults = reloaded.with_services()?.routes.system.clone();
        assert!(defaults.iter().any(|r| r.outbound == "direct"
            && r.rule_set.iter().any(|s| s == "geoip-builtin-overseas")));
        let mut configured = reloaded;
        configured.select_service("Models", "direct".into())?;
        let enabled = configured.with_services()?;
        assert!(
            enabled
                .routes
                .system
                .iter()
                .filter(|r| r.outbound == "Models")
                .cloned()
                .eq(rules.iter().filter(|r| configured.service_id(&r.outbound) == "Models")
                    .cloned().map(|r| config::Rule { outbound: "Models".into(), ..r }))
        );
        drop(enabled);
        configured.select_service("Models", String::new())?;
        assert!(configured.with_services()?.routes.system == defaults);
        Ok(())
    }

    #[test]
    fn imported_service_rules_replace_only_the_service_layer() -> Result<()> {
        let mut p: Profile = serde_json::from_str(config::DEFAULT_PROFILE)?;
        p.nodes =
            serde_json::from_value(json!([{"tag":"Models","server":"192.0.2.1","port":1081}]))?;
        p.select_service("Models", "Models".into())?;
        p.mode = config::RoutingMode::Global;
        p.routes.personal =
            serde_json::from_value(json!([{"domain":["personal.test"],"outbound":"Models"}]))?;
        p.routes.system = vec![config::Rule::lan_addresses()];
        let import = |profile: &Profile, rules| -> Result<Profile> {
            let next = serde_json::from_value::<PanelEdit>(json!({"import_system_rules":rules}))?
                .merge(&serde_json::to_string(profile)?)?;
            next.validate()?;
            Ok(next)
        };
        let rules = json!([{"domain":["service.test"],"outbound":"Models"}]);
        let next = import(&p, rules.clone())?;
        let again = import(&next, rules)?;
        assert_eq!(serde_json::to_value(&next)?, serde_json::to_value(&again)?);
        assert!(again.mode == p.mode && again.service_groups == p.service_groups);
        let expanded = again.with_services()?;
        assert_eq!(expanded.routes.personal[0].outbound, "Models");
        assert_eq!(expanded.routes.system.len(), 2);
        assert!(expanded.routes.system[0] == config::Rule::lan_addresses());
        assert_eq!(expanded.routes.system[1].outbound, "wayloom-Models-1");
        assert!(import(&again, json!([])).is_err());
        let remote = json!({"rule_set":["geosite-google"],"outbound":"Models"});
        assert!(import(&again, json!([remote])).is_err());
        p.routes.personal = serde_json::from_value(json!([remote]))?;
        p.validate()?;
        assert_eq!(
            crate::rule_data::definition(None, "geosite-google", None)?["type"],
            "remote"
        );
        for invalid in [
            json!({"domain":["x.test"],"outbound":"direct"}),
            json!({"domain":["x.test"],"action":"reject"}),
            json!({"domain":["bad domain"],"outbound":"Models"}),
        ] {
            assert!(import(&again, json!([invalid])).is_err());
        }
        assert!(import(&again, json!([{"domain":["x.test"],"outbound":"unknown"}])).is_err());
        assert!(
            import(
                &again,
                json!([{"rule_set":["geosite-preset-missing"],"outbound":"Models"}])
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn enabling_groups_without_import_preserves_rules_default_and_pins() -> Result<()> {
        let mut p: Profile = serde_json::from_str(config::DEFAULT_PROFILE)?;
        p.service_groups = None;
        p.nodes = serde_json::from_value(json!([{"tag":"n","server":"localhost","port":1081}]))?;
        p.groups = serde_json::from_value(json!([
            {"tag":"a","outbounds":["n"],"selected":"n"}, {"tag":"b","outbounds":["n"],"selected":"n"}]))?;
        p.routes.ordinary =
            serde_json::from_value(json!([{"network":"tcp","outbound":"selected"}]))?;
        let enable = |p: &Profile| -> Result<Profile> {
            serde_json::from_value::<PanelEdit>(json!({"changes":{"enable_service_groups":true}}))?
                .merge(&serde_json::to_string(p)?)
        };
        let mut next = enable(&p)?;
        assert_eq!(next.default_selection(), p.default_selection());
        assert!(next.routes.ordinary == p.routes.ordinary);
        assert!(next.with_services()?.routes.system.is_empty());
        next.select_service("Anthropic", "n".into())?;
        assert_eq!(enable(&next)?.service_groups, next.service_groups);
        Ok(())
    }
}
