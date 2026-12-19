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
        mode: Option<config::RoutingMode>,
        #[serde(default)]
        group_selections: BTreeMap<String, String>,
        #[serde(default)]
        service_selections: BTreeMap<String, String>,
        #[serde(default)]
        enable_service_groups: bool,
    },
    CorpRoutes {
        domains: String,
        cidrs: String,
    },
    SaveCorpRules(crate::corplink::CorpEdit),
    ImportSystemRules(Vec<config::Rule>),
    SaveSystemRules { base: String, rules: Vec<config::Rule> },
    ConfirmServiceMigration {
        revision: String,
    },
    CopyCorpRule {
        field: String,
        value: String,
    },
    ImportCorpRules {
        tag: String,
        rules: crate::corplink::CorpRules,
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
        if let Self::SaveSystemRules { base, rules } = self {
            return files.edit_catalog(&base, rules);
        }
        let replace = matches!(&self, Self::Replace { .. });
        let raw = files.personal.trim_start_matches('\u{feff}');
        let separate = crate::Controller::references_system_file(raw);
        let current = files.resolve(raw)?;
        let edit = match self {
            Self::Replace { base, text } if separate => {
                Self::Replace {
                    base: if base == raw || base == files.personal { current.clone() } else { base },
                    text: files.resolve(&text)?,
                }
            }
            other => other,
        };
        let mut p = edit.merge(&current)?;
        if !replace {
            return Ok(p);
        }
        if let Ok(stored) = serde_json::from_str::<Profile>(&current) {
            ensure!(restore_catalog || p.service_rules.is_none() || p.service_rules == stored.service_rules,
                "请在「系统服务」编辑 system-rules.json");
            if !restore_catalog && p.service_rules.is_none() { p.service_rules = stored.service_rules; }
        }
        let path = ctl.corp_path();
        if path.try_exists()? {
            // JSON 编辑器只展示个人字段；原生客户端也可能原样回传待迁移的旧清单。
            let old = serde_json::from_str::<config::RuleLists>(&current)
                .map(|v| v.internal)
                .unwrap_or_default();
            ensure!(
                p.routes.internal.is_empty()
                    || p.routes
                        .internal
                        .iter()
                        .map(config::Rule::with_implicit_route)
                        .eq(old.iter().map(config::Rule::with_implicit_route)),
                "请在「飞连内网」编辑 corplink-rules.json"
            );
            p.routes.internal = old;
            let mut effective = p.clone();
            crate::Controller::overlay_corp(&mut effective, &path)?;
            effective.validate()?;
        } else {
            p.validate()?;
        }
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
            Self::SaveSystemRules { .. } => anyhow::bail!("保存系统服务规则需要原始文件版本"),
            Self::ConfirmServiceMigration { revision } => {
                let mut p: Profile = serde_json::from_str(current)?;
                ensure!(
                    revision == crate::profile_revision(current) && p.pending_service_migration(),
                    "配置已变化，请重新读取后再确认服务分流"
                );
                p.service_rules = Some(Vec::new());
                Ok(p)
            }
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
                mode,
                group_selections,
                service_selections,
                enable_service_groups,
            } => {
                let mut p: Profile = serde_json::from_str(current)?;
                if let Some(v) = tun {
                    p.tun = v;
                }
                if let Some(v) = system_proxy {
                    p.system_proxy = v;
                }
                if let Some(v) = selected {
                    p.selected = Some(v);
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
            Self::CorpRoutes { domains, cidrs } => {
                let mut p: Profile = serde_json::from_str(current)?;
                p.add_corp_routes(&domains, &cidrs)?;
                Ok(p)
            }
            Self::ImportCorpRules { tag, rules } => {
                let mut p: Profile = serde_json::from_str(current)?;
                p.import_corp_rules(tag, rules)?;
                Ok(p)
            }
            Self::Replace { base, text } => {
                ensure!(
                    base == current,
                    crate::desktop::Failure::new(
                        "profile_conflict",
                        "配置已被其他入口修改，请重新读取后合并编辑"
                    )
                );
                let mut candidate: Profile = serde_json::from_str(&text)?;
                candidate.stabilize_service_rules();
                Ok(candidate)
            }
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
    fn published_system_rules_only_apply_after_import_and_survive_reload() -> Result<()> {
        let fresh: Profile = serde_json::from_str(config::DEFAULT_PROFILE)?;
        assert!(
            !fresh.has_service_rules()
                && !fresh.pending_service_migration()
                && fresh.with_services()?.routes.system.is_empty()
        );
        let rules: Vec<config::Rule> = serde_json::from_str(config::PUBLISHED_SERVICE_RULES)?;
        let imported = serde_json::from_value::<PanelEdit>(json!({"import_system_rules":rules}))?
            .merge(config::DEFAULT_PROFILE)?;
        let reloaded: Profile = serde_json::from_slice(&serde_json::to_vec(&imported)?)?;
        reloaded.validate()?;
        assert!(reloaded.service_rules.as_deref() == Some(rules.as_slice()));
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
                .eq(rules.iter().filter(|r| r.service_id() == "Models")
                    .cloned().map(|r| config::Rule { outbound: "Models".into(), ..r }))
        );
        drop(enabled);
        configured.select_service("Models", String::new())?;
        assert!(configured.with_services()?.routes.system == defaults);
        Ok(())
    }

    #[test]
    fn five_group_import_preserves_explicit_routes_to_retired_selectors() -> Result<()> {
        let mut doc: serde_json::Value = serde_json::from_str(config::DEFAULT_PROFILE)?;
        doc["nodes"] = json!([
            {"tag":"General","server":"192.0.2.1","port":1080},
            {"tag":"hk","server":"192.0.2.2","port":1080}
        ]);
        doc["service_groups"] = json!({"Models":"direct","General":"hk","Checks":"hk"});
        doc["service_rules"] = json!([
            {"domain":["old.test"],"outbound":"Leisure"}, {"outbound":"Other"}
        ]);
        doc["groups"] = json!([{"tag":"home","outbounds":["Checks","hk"],"selected":"Checks"}]);
        doc["final"] = json!("Checks");
        doc["rules"] = json!([
            {"domain":["personal.test"],"outbound":"service:General"},
            {"domain":["alias.test"],"outbound":"wayloom-General-1"},
            {"domain":["unpinned.test"],"outbound":"service:Leisure"},
            {"domain":["node.test"],"outbound":"General"}
        ]);
        let old: Profile = serde_json::from_value(doc.clone())?;
        old.validate()?;
        assert_eq!(old.service_names().len(), 8);
        let import = || -> Result<_> {
            Ok(PanelEdit::ImportSystemRules(serde_json::from_str(config::PUBLISHED_SERVICE_RULES)?))
        };
        let next = import()?.merge(&doc.to_string())?;
        next.validate()?;
        assert_eq!(next.service_names(), ["Anthropic", "Models", "Mainland", "Overseas", "Other"]);
        assert_eq!(next.service_groups.as_ref().unwrap(), &BTreeMap::from([("Models".into(), "direct".into())]));
        assert_eq!(next.fallback, "hk");
        assert_eq!(next.groups[0].outbounds, ["hk"]);
        assert_eq!(next.groups[0].selected, "hk");
        assert_eq!(next.routes.ordered().map(|r| r.outbound.as_str()).collect::<Vec<_>>(),
            ["hk", "hk", "hk", "General"]);
        let saved = serde_json::to_string(&next)?;
        assert_eq!(serde_json::to_string(&import()?.merge(&saved)?)?, saved);
        doc["service_groups"] = json!({"Models":"direct","AI 模型":"hk"});
        assert!(serde_json::from_value::<Profile>(doc).is_err());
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
            crate::rule_data::definition("geosite-google", None)?["type"],
            "remote"
        );
        for invalid in [
            json!({"domain":["x.test"],"outbound":"direct"}),
            json!({"domain":["x.test"],"action":"reject"}),
            json!({"domain":["bad domain"],"outbound":"Checks"}),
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
