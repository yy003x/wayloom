use crate::{Profile, config};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PanelEdit {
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
    pub(crate) fn merge_personal(self, ctl: &crate::Controller) -> Result<Profile> {
        let replace = matches!(&self, Self::Replace { .. });
        let current = ctl.profile_text()?;
        let mut p = self.merge(&current)?;
        if !replace {
            return Ok(p);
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
                if enable_service_groups && p.service_groups.is_none() {
                    // 启用内置分组只追加规则，已有规则引用的默认出口保持原义。
                    let previous = p.default_selection().to_owned();
                    p.service_groups = Some(BTreeMap::new());
                    if p.default_selection() != previous {
                        p.selected = Some(previous);
                    }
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
    fn enable_service_groups_appends_rules_and_preserves_default_and_pins() -> Result<()> {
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
        assert!(!next.with_services()?.routes.system.is_empty());
        next.select_service("Anthropic", "n".into())?;
        assert_eq!(enable(&next)?.service_groups, next.service_groups);
        Ok(())
    }
}
