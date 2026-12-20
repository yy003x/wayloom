use super::Rule;
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(from = "StoredRules", into = "StoredRules")]
pub struct RuleLists {
    pub personal: Vec<Rule>,
    pub internal: Vec<Rule>,
    pub ordinary: Vec<Rule>,
    pub system: Vec<Rule>,
    pub(crate) legacy_layout: bool,
}

#[derive(Serialize, Deserialize)]
struct StoredRules {
    rules: Vec<StoredRule>,
    #[serde(default, skip_serializing)]
    local_rules: Option<Vec<Rule>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    internal_rules: Option<Vec<Rule>>,
    system_rules: Option<Vec<Rule>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
    #[serde(flatten)]
    rule: Rule,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Personal,
    Import,
}

impl From<StoredRules> for RuleLists {
    fn from(stored: StoredRules) -> Self {
        let legacy = stored.local_rules.is_some()
            || (stored.internal_rules.is_none() && stored.system_rules.is_none());
        let mut lists = Self {
            legacy_layout: legacy,
            ..Self::default()
        };
        for rule in stored.local_rules.into_iter().flatten() {
            if rule.corplink_rules_tag.is_some() {
                lists.internal.push(rule);
            } else {
                lists.personal.push(rule);
            }
        }
        lists
            .internal
            .extend(stored.internal_rules.into_iter().flatten());
        lists.system = stored.system_rules.unwrap_or_default();
        for entry in stored.rules {
            // 旧普通规则没有逐条来源，保持原来的优先级和刷新行为。
            match entry.source {
                Some(Source::Import) => lists.ordinary.push(entry.rule),
                None if legacy => lists.ordinary.push(entry.rule),
                _ => lists.personal.push(entry.rule),
            }
        }
        lists
    }
}

impl From<RuleLists> for StoredRules {
    fn from(lists: RuleLists) -> Self {
        let rules = lists
            .personal
            .into_iter()
            .map(|rule| StoredRule { source: None, rule })
            .chain(lists.ordinary.into_iter().map(|rule| StoredRule {
                source: Some(Source::Import),
                rule,
            }))
            .collect();
        Self {
            rules,
            internal_rules: (!lists.internal.is_empty()).then_some(lists.internal),
            system_rules: Some(lists.system),
            local_rules: None,
        }
    }
}

impl RuleLists {
    pub(crate) fn read_backup_sources(doc: &mut serde_json::Value) {
        // 完整备份未区分系统层、内网层时，普通规则随订阅刷新。保留逐条指定的来源。
        if doc.get("system_rules").is_none() && doc.get("internal_rules").is_none()
            && let Some(rules) = doc.get_mut("rules").and_then(serde_json::Value::as_array_mut) {
            for rule in rules.iter_mut().filter_map(serde_json::Value::as_object_mut) {
                rule.entry("source").or_insert_with(|| "import".into());
            }
        }
    }

    pub fn ordered(&self) -> impl Iterator<Item = &Rule> {
        self.personal
            .iter()
            .chain(&self.internal)
            .chain(&self.ordinary)
            .chain(&self.system)
    }
    pub(super) fn ordered_mut(&mut self) -> impl Iterator<Item = &mut Rule> {
        self.personal
            .iter_mut()
            .chain(&mut self.internal)
            .chain(&mut self.ordinary)
            .chain(&mut self.system)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Profile, Snapshot};
    use anyhow::Result;
    use serde_json::{Value, json};

    #[test]
    fn legacy_profile_migrates_by_ownership_and_preserves_rule_priority() -> Result<()> {
        let rule =
            |label: &str| json!({"label":label,"domain":["collision.test"],"outbound":"direct"});
        let mut company = rule("company");
        company["corplink_rules_tag"] = json!("internal-rules-v1.0.1");
        let mut old: Value = serde_json::from_str(crate::config::DEFAULT_PROFILE)?;
        let obj = old.as_object_mut().unwrap();
        obj.remove("system_rules");
        obj.remove("internal_rules");
        obj.remove("service_groups");
        obj.insert("local_rules".into(), json!([company, rule("personal")]));
        obj.insert("rules".into(), json!([rule("ordinary")]));
        let mut profile: Profile = serde_json::from_value(old)?;
        profile
            .routes
            .system
            .push(serde_json::from_value(rule("system"))?);
        let saved = serde_json::to_value(&profile)?;
        assert!(saved.get("local_rules").is_none());
        assert_eq!(saved["rules"][0]["label"], "personal");
        assert!(saved["rules"][0].get("source").is_none());
        assert_eq!(saved["rules"][1]["source"], "import");
        assert_eq!(saved["internal_rules"][0], company);
        assert_eq!(saved["system_rules"][0]["label"], "system");
        let mut restored: Profile = serde_json::from_value(saved.clone())?;
        assert_eq!(serde_json::to_value(&restored)?, saved);
        assert_eq!(
            restored
                .routes
                .ordered()
                .map(|r| r.label.as_str())
                .collect::<Vec<_>>(),
            ["personal", "company", "ordinary", "system"]
        );
        // 四条规则都匹配同一域名，检查传给内核的实际顺序和元数据剥离。
        for (index, r) in restored.routes.ordered_mut().enumerate() {
            r.outbound = format!("exit-{index}");
        }
        restored.nodes = serde_json::from_value(json!(
            (0..4)
                .map(|index| json!({
                    "tag":format!("exit-{index}"),"server":"127.0.0.1","port":3000+index
                }))
                .collect::<Vec<_>>()
        ))?;
        let snapshot: Snapshot = serde_json::from_value(json!({
            "profile":restored,"secret":"0123456789abcdef0123456789abcdef"
        }))?;
        let dir = tempfile::tempdir()?;
        let runtime = snapshot.render_in(dir.path())?;
        let targets: Vec<_> = runtime["route"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["domain"] == json!(["collision.test"]))
            .map(|r| {
                assert!(r.get("source").is_none() && r.get("corplink_rules_tag").is_none());
                r["outbound"].as_str().unwrap()
            })
            .collect();
        assert_eq!(targets, ["exit-0", "exit-1", "exit-2", "exit-3"]);
        Ok(())
    }
}
