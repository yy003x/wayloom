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
    },
    CorpRoutes {
        domains: String,
        cidrs: String,
    },
    Replace {
        base: String,
        text: String,
    },
}

impl PanelEdit {
    pub(crate) fn merge(self, current: &str) -> Result<Profile> {
        match self {
            Self::Changes {
                tun,
                system_proxy,
                selected,
                mode,
                group_selections,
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
                Ok(p)
            }
            Self::CorpRoutes { domains, cidrs } => {
                let mut p: Profile = serde_json::from_str(current)?;
                p.add_corp_routes(&domains, &cidrs)?;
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
                Ok(serde_json::from_str(&text)?)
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
