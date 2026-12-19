use crate::{Controller, Profile, config::Rule, private_write};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const FILE: &str = "system-rules.json";
const OLD_FILE: &str = "system_rules.json";
const REFERENCE: &str = "service_rules_file";

fn optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("无法读取 {}", path.display())),
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(crate) struct ProfileFiles {
    personal: String,
    rules: Option<String>,
}

impl Controller {
    pub fn profile_text(&self) -> Result<String> {
        self.resolve_service_file(self.personal_text()?)
    }
    pub(crate) fn system_path(&self) -> PathBuf {
        self.profile_location().with_file_name(FILE)
    }

    fn journal_path(&self) -> PathBuf {
        self.profile_location()
            .with_file_name(".system-rules-transaction.json")
    }

    pub(crate) fn stored_files(&self) -> Result<ProfileFiles> {
        Ok(ProfileFiles {
            personal: fs::read_to_string(self.profile_location())?,
            rules: optional(&self.system_path())?,
        })
    }

    pub(crate) fn resolve_service_file(&self, raw: String) -> Result<String> {
        let Ok(mut doc) = serde_json::from_str::<Value>(&raw) else {
            return Ok(raw);
        };
        let Some(reference) = doc.get(REFERENCE) else {
            return Ok(raw);
        };
        ensure!(
            (reference == FILE || reference == OLD_FILE) && doc.get("service_rules").is_none(),
            "个人配置的 service_rules_file 必须为 {FILE}，不能同时包含 service_rules"
        );
        let old_path = self.profile_location().with_file_name(OLD_FILE);
        let path = if reference == OLD_FILE && old_path.try_exists()? {
            old_path
        } else {
            self.system_path()
        };
        let (_, rules) = Self::read_system_file(&path)?;
        doc.as_object_mut().unwrap().remove(REFERENCE);
        doc["service_rules"] = json!(rules);
        Ok(serde_json::to_string_pretty(&doc)?)
    }

    fn read_system_file(path: &Path) -> Result<(String, Vec<Rule>)> {
        let raw =
            fs::read_to_string(path).with_context(|| format!("无法读取 {}", path.display()))?;
        let rules = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .with_context(|| format!("无法解析 {}", path.display()))?;
        Ok((raw, rules))
    }

    pub(crate) fn references_system_file(raw: &str) -> bool {
        serde_json::from_str::<Value>(raw)
            .ok()
            .is_some_and(|p| p.get(REFERENCE).is_some())
    }

    // 调用方持有平台配置锁。首次迁移只移动既有数组，不导入远端，也不重新分类。
    pub fn initialize_system_files(&self) -> Result<()> {
        if let Some(text) = optional(&self.journal_path())? {
            let (before, after): (ProfileFiles, ProfileFiles) = serde_json::from_str(&text)?;
            // 先按事务创建时的文件名完成恢复，再迁移文件及个人配置引用。
            let old_transaction = [&before, &after].iter().any(|f| {
                serde_json::from_str::<Value>(f.personal.trim_start_matches('\u{feff}'))
                    .is_ok_and(|p| p[REFERENCE] == OLD_FILE)
            });
            let name = if old_transaction { OLD_FILE } else { FILE };
            self.publish_files(
                &before,
                &after,
                self.profile_location().with_file_name(name),
            )?;
            fs::remove_file(self.journal_path())?;
        }
        let personal = fs::read_to_string(self.profile_location())?;
        let Ok(mut doc) = serde_json::from_str::<Value>(personal.trim_start_matches('\u{feff}'))
        else {
            return Ok(());
        };
        self.migrate_system_filename(&personal, &mut doc)?;
        if doc.get(REFERENCE).is_some() {
            return Ok(());
        }
        let Some(rules) = doc.get("service_rules").filter(|v| v.is_array()) else {
            return Ok(());
        };
        let before = ProfileFiles {
            personal,
            rules: optional(&self.system_path())?,
        };
        if let Some(existing) = &before.rules {
            ensure!(
                serde_json::from_str::<Value>(existing.trim_start_matches('\u{feff}'))? == *rules,
                "{FILE} 与 profile.json 中的旧分类不同，请核对两个文件后再迁移"
            );
        }
        let after = self.split_document(doc, &before)?;
        self.replace_files(&before, &after)
    }

    fn migrate_system_filename(&self, personal: &str, doc: &mut Value) -> Result<()> {
        let old_path = self.profile_location().with_file_name(OLD_FILE);
        let new_path = self.system_path();
        let old_text = optional(&old_path)?;
        if doc[REFERENCE] == OLD_FILE {
            ensure!(
                doc.get("service_rules").is_none(),
                "个人配置不能同时包含 service_rules_file 和 service_rules"
            );
        }
        if let Some(old) = old_text.as_deref() {
            let parse =
                |text: &str| serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'));
            if let Some(inline) = doc.get("service_rules").filter(|v| v.is_array()) {
                ensure!(
                    parse(old)? == *inline,
                    "{OLD_FILE} 与 profile.json 中的旧分类不同，请核对后再迁移"
                );
            }
            if let Some(new) = optional(&new_path)? {
                ensure!(
                    old == new || parse(old)? == parse(&new)?,
                    "{OLD_FILE} 与 {FILE} 内容不同，已保留两份文件，请核对后再迁移"
                );
            } else {
                let mut temp =
                    tempfile::NamedTempFile::new_in(old_path.parent().context("缺少配置目录")?)?;
                temp.write_all(old.as_bytes())?;
                temp.as_file().sync_all()?;
                temp.persist_noclobber(&new_path)?;
            }
        }
        if doc[REFERENCE] == OLD_FILE {
            // 如果上次改名后程序退出，只需补写引用。
            ensure!(
                new_path.is_file(),
                "找不到系统服务规则 {OLD_FILE} 或 {FILE}"
            );
            ensure!(
                fs::read_to_string(self.profile_location())? == personal,
                "个人配置已改变，请重新读取"
            );
            doc[REFERENCE] = json!(FILE);
            private_write(self.profile_location(), &serde_json::to_vec_pretty(doc)?)?;
        }
        if old_text.is_some() {
            ensure!(
                optional(&old_path)? == old_text,
                "{OLD_FILE} 已被修改，请核对后再迁移"
            );
            fs::remove_file(old_path)?;
        }
        Ok(())
    }

    fn split_document(&self, mut doc: Value, before: &ProfileFiles) -> Result<ProfileFiles> {
        ensure!(
            doc.get(REFERENCE).is_none(),
            "候选配置需要包含完整的服务分类"
        );
        let mut old =
            serde_json::from_str::<Value>(before.personal.trim_start_matches('\u{feff}')).ok();
        let separate = old
            .as_ref()
            .and_then(|p| p.get(REFERENCE))
            .is_some_and(|v| v == FILE);
        let mut rules = if separate { None } else { before.rules.clone() };
        if doc.get("service_rules").is_some_and(Value::is_array) {
            // 仅修改个人字段时保留独立文件原文，避免重排用户编辑的 JSON。
            let value = doc
                .as_object_mut()
                .unwrap()
                .remove("service_rules")
                .unwrap();
            rules = Some(match &before.rules {
                Some(text)
                    if {
                        let existing = text.trim_start_matches('\u{feff}');
                        serde_json::from_str::<Value>(existing).ok().as_ref() == Some(&value)
                            || serde_json::from_str::<Vec<Rule>>(existing).is_ok_and(|previous| {
                                serde_json::from_value::<Vec<Rule>>(value.clone())
                                    .is_ok_and(|next| previous == next)
                            })
                    } =>
                {
                    text.clone()
                }
                Some(_) if !separate => {
                    anyhow::bail!("已有独立的 {FILE}，请核对文件后再保存")
                }
                _ => serde_json::to_string_pretty(&value)?,
            });
            // 分类单独修改时沿用个人文件原文，让已经打开的个人编辑器继续使用原版本。
            if separate && let Some(previous) = old.as_mut() {
                previous.as_object_mut().unwrap().remove(REFERENCE);
                let normalize = |v| -> Result<Value> {
                    Ok(serde_json::to_value(serde_json::from_value::<Profile>(v)?)?)
                };
                if let (Ok(a), Ok(b)) = (normalize(previous.take()), normalize(doc.clone()))
                    && a == b
                {
                    return Ok(ProfileFiles {
                        personal: before.personal.clone(),
                        rules,
                    });
                }
            }
            doc[REFERENCE] = json!(FILE);
        }
        Ok(ProfileFiles {
            personal: serde_json::to_string_pretty(&doc)?,
            rules,
        })
    }

    pub(crate) fn files_for(
        &self,
        profile: &Profile,
        before: &ProfileFiles,
    ) -> Result<ProfileFiles> {
        self.split_document(serde_json::to_value(profile)?, before)
    }

    // 调用方持有配置锁，传入完整的候选配置（包括可携带的服务分类）。
    pub fn persist_complete_profile(&self, text: &str) -> Result<()> {
        let before = self.stored_files()?;
        let after = self.split_document(serde_json::from_str(text)?, &before)?;
        self.replace_files(&before, &after)
    }

    fn publish_files(
        &self,
        before: &ProfileFiles,
        after: &ProfileFiles,
        system_path: PathBuf,
    ) -> Result<()> {
        // 固定两个目标，恢复时允许已经写完的一项，遇到外部编辑则停止。
        let targets = [
            (system_path, before.rules.as_deref(), after.rules.as_deref()),
            (
                self.profile_location().to_owned(),
                Some(before.personal.as_str()),
                Some(after.personal.as_str()),
            ),
        ];
        let mut pending = Vec::new();
        for (path, old, new) in &targets {
            let current = optional(path)?;
            if current.as_deref() == *new {
                continue;
            }
            ensure!(
                current.as_deref() == *old,
                "{} 已被其他入口修改，请重新读取",
                path.display()
            );
            pending.push((path, new));
        }
        for (path, new) in pending {
            match new {
                Some(text) => private_write(path, text.as_bytes())?,
                None => fs::remove_file(path)?,
            }
        }
        Ok(())
    }

    pub(crate) fn replace_files(&self, before: &ProfileFiles, after: &ProfileFiles) -> Result<()> {
        if before == after {
            return Ok(());
        }
        let paired = before.personal != after.personal && before.rules != after.rules;
        if paired {
            ensure!(
                self.stored_files()? == *before,
                "配置已被其他入口修改，请重新读取"
            );
            private_write(&self.journal_path(), &serde_json::to_vec(&(before, after))?)?;
        }
        if let Err(error) = self.publish_files(before, after, self.system_path()) {
            if paired {
                private_write(&self.journal_path(), &serde_json::to_vec(&(after, before))?)?;
                self.publish_files(after, before, self.system_path())
                    .with_context(|| format!("保存失败（{error:#}），还原配置失败"))?;
                fs::remove_file(self.journal_path())?;
            }
            return Err(error);
        }
        if paired {
            fs::remove_file(self.journal_path())?;
        }
        Ok(())
    }

    pub(crate) fn system_document(&self) -> Result<Value> {
        let personal = self.personal_text()?;
        let doc: Value = serde_json::from_str(&personal)?;
        let (text, rules) = if doc.get(REFERENCE) == Some(&json!(FILE))
            && doc.get("service_rules").is_none()
        {
            let (raw, rules) = Self::read_system_file(&self.system_path())?;
            (raw.trim_start_matches('\u{feff}').to_owned(), Some(rules))
        } else {
            let profile: Profile = serde_json::from_str(&self.resolve_service_file(personal)?)?;
            (
                serde_json::to_string_pretty(profile.service_rules.as_deref().unwrap_or_default())?,
                profile.service_rules,
            )
        };
        let base = crate::profile_revision(&serde_json::to_string(&rules)?);
        Ok(json!({"path":self.system_path(),"base":base,"text":text}))
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::{config::DEFAULT_PROFILE, edit::PanelEdit};

    #[test]
    fn filename_migration_preserves_rules_and_reports_divergent_copies() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut profile: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        profile.as_object_mut().unwrap().remove("service_rules");
        profile[REFERENCE] = json!(OLD_FILE);
        let old_profile = profile.to_string();
        let old_path = dir.path().join(OLD_FILE);
        let rules = "[ { \"outbound\": \"其他\" } ]\n";
        fs::write(ctl.profile_location(), &old_profile)?;
        fs::write(&old_path, rules)?;
        fs::write(ctl.system_path(), "[]")?;
        assert!(
            ctl.initialize_system_files()
                .unwrap_err()
                .to_string()
                .contains("内容不同")
        );
        assert_eq!(fs::read_to_string(ctl.profile_location())?, old_profile);
        assert_eq!(fs::read_to_string(&old_path)?, rules);
        assert_eq!(fs::read_to_string(ctl.system_path())?, "[]");
        fs::remove_file(ctl.system_path())?;
        ctl.initialize_system_files()?;
        profile[REFERENCE] = json!(FILE);
        assert_eq!(
            serde_json::from_str::<Value>(&ctl.personal_text()?)?,
            profile
        );
        assert_eq!(fs::read_to_string(ctl.system_path())?, rules);
        assert!(!old_path.try_exists()?);
        assert_eq!(ctl.resolve_service_file(old_profile)?, ctl.profile_text()?);
        Ok(())
    }

    #[test]
    fn old_transaction_finishes_before_filename_migration() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut profile: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        profile.as_object_mut().unwrap().remove("service_rules");
        profile[REFERENCE] = json!(OLD_FILE);
        let before = ProfileFiles {
            personal: profile.to_string(),
            rules: Some("[]".into()),
        };
        profile["mixed_port"] = json!(12080);
        let after = ProfileFiles {
            personal: profile.to_string(),
            rules: Some(r#"[{"outbound":"其他"}]"#.into()),
        };
        fs::write(ctl.profile_location(), &before.personal)?;
        fs::write(dir.path().join(OLD_FILE), after.rules.as_ref().unwrap())?;
        fs::write(ctl.journal_path(), serde_json::to_vec(&(&before, &after))?)?;
        ctl.initialize_system_files()?;
        assert_eq!(ctl.profile()?.mixed_port, 12080);
        assert_eq!(ctl.system_document()?["text"], after.rules.unwrap());
        assert!(!dir.path().join(OLD_FILE).exists() && !ctl.journal_path().exists());
        Ok(())
    }

    #[test]
    fn split_rules_use_the_same_priority_in_lookup_and_overview() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut old: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        old["rules"] = json!([
            {"domain":["api.corp.test"],"network":"tcp","outbound":"direct"},
            {"source":"import","domain":["subscription.test"],"outbound":"direct"}
        ]);
        old["system_rules"] = json!([{"domain":["template.test"],"action":"reject"}]);
        old["service_groups"] = json!({"Models":"direct"});
        old["service_rules"] = json!([
            {"label":"私有分类","domain_suffix":["corp.test","models.wayloom-check.net","template.test","subscription.test"],"outbound":"AI 模型"},
            {"outbound":"其他"}
        ]);
        fs::write(ctl.profile_location(), old.to_string())?;
        ctl.initialize_system_files()?;
        let personal = ctl.personal_text()?;
        let disk: Value = serde_json::from_str(&personal)?;
        assert_eq!(disk[REFERENCE], FILE);
        assert!(disk.get("service_rules").is_none());
        for key in ["rules", "system_rules", "service_groups"] {
            assert_eq!(disk[key], old[key]);
        }
        let system = fs::read_to_string(ctl.system_path())?;
        assert_eq!(
            serde_json::from_str::<Value>(&system)?,
            old["service_rules"]
        );
        assert_eq!(
            json!(ctl.shareable_profile()?)["service_rules"],
            old["service_rules"]
        );
        ctl.initialize_system_files()?;
        let corp = json!({"domain_suffix":["corp.test"],"ip_cidr":["198.51.100.0/24"]}).to_string();
        fs::write(ctl.corp_path(), &corp)?;
        let lookup = |host, network| {
            ctl.desktop_action("lookup-rule", json!({"host":host,"network":network}))
        };
        let overview = ctl.desktop_profile()?;
        let rows: Vec<_> = ["local_rules", "rule_entries"]
            .into_iter()
            .flat_map(|key| overview[key].as_array().unwrap())
            .collect();
        for (host, network, source, outlet) in [
            ("api.corp.test", "tcp", "personal", json!("direct")),
            ("api.corp.test", "udp", "internal", Value::Null),
            ("www.corp.test", "tcp", "internal", json!("corplink")),
            ("198.51.100.5", "udp", "internal", Value::Null),
            ("subscription.test", "tcp", "import", json!("direct")),
            ("template.test", "tcp", "system", Value::Null),
            (
                "models.wayloom-check.net",
                "tcp",
                "classification",
                json!("Models"),
            ),
        ] {
            let hit = lookup(host, network)?;
            let row = rows[hit["first"].as_u64().unwrap() as usize - 1];
            assert_eq!(row["source"], source, "{host} {network}");
            assert_eq!(hit["outlet"], outlet, "{host} {network}");
            if outlet.is_null() {
                assert_eq!(row["action"], "reject");
            }
            if host == "api.corp.test" && network == "tcp" {
                assert!(hit["matches"].as_array().unwrap().len() >= 3);
            }
        }
        let mut p = ctl.profile()?;
        p.routes.personal.clear();
        ctl.with_saved_profile(Some(&p), || Ok(()))?;
        assert_eq!(lookup("api.corp.test", "tcp")?["outlet"], "corplink");
        assert_eq!(fs::read_to_string(ctl.system_path())?, system);
        assert_eq!(fs::read_to_string(ctl.corp_path())?, corp);
        Ok(())
    }

    #[test]
    fn independent_edits_reject_stale_versions_and_rollback_both_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        ctl.initialize_system_files()?;
        ctl.initialize_corp_document()?;
        let personal = ctl.desktop_action("editor-profile", Value::Null)?;
        let draft: Value = serde_json::from_str(personal["text"].as_str().unwrap())?;
        assert!(draft.get("service_rules").is_none() && draft.get("internal_rules").is_none());
        let catalog = ctl.system_document()?;
        let rules = json!([{"domain_suffix":["example.test"],"outbound":"AI 模型"}]);
        let edit = json!({"save_system_rules":{"base":catalog["base"],"rules":rules}});
        let merge = |request| serde_json::from_value::<PanelEdit>(request)?.merge_personal(&ctl);
        let p = merge(edit.clone())?;
        ctl.with_saved_profile(Some(&p), || Ok(()))?;
        assert_eq!(ctl.personal_text()?, personal["base"]);
        assert!(merge(edit).err().unwrap().to_string().contains("已被修改"));
        let replace =
            |text: &Value| json!({"replace":{"base":personal["base"],"text":text.to_string()}});
        let mut next = draft.clone();
        next["service_rules"] = json!([]);
        assert!(
            merge(replace(&next))
                .err()
                .unwrap()
                .to_string()
                .contains("系统服务")
        );
        next = draft;
        next["mixed_port"] = json!(12080);
        let p = merge(replace(&next))?;
        ctl.with_saved_profile(Some(&p), || Ok(()))?;
        assert!(merge(replace(&next)).is_err());
        let before = ctl.stored_files()?;
        let invalid = json!({"save_system_rules":{"base":ctl.system_document()?["base"],
            "rules":[{"outbound":"其他"},{"outbound":"AI 模型","domain":["example.org"]}]}});
        let rejected = ctl
            .run_change(crate::Change::Panel(invalid.to_string()))
            .unwrap_err();
        assert!(rejected.to_string().contains("末尾"), "{rejected:#}");
        assert!(ctl.stored_files()? == before);
        let corp_base = ctl.corp_document()?["base"].clone();
        let changed_corp = r#"{"domain_suffix":["corp.example.org"],"ip_cidr":[]}"#;
        fs::write(ctl.corp_path(), changed_corp)?;
        let stale = json!({"save_corp_rules":{"base":corp_base,"text":changed_corp}});
        let rejected = ctl
            .run_change(crate::Change::Panel(stale.to_string()))
            .unwrap_err();
        assert!(rejected.to_string().contains("已改变"), "{rejected:#}");
        assert_eq!(fs::read_to_string(ctl.corp_path())?, changed_corp);
        let mut p = ctl.profile()?;
        p.mixed_port += 1;
        p.import_service_rules(Vec::new());
        assert!(
            ctl.with_saved_profile(Some(&p), || -> Result<()> { anyhow::bail!("取消应用") })
                .is_err()
        );
        assert!(ctl.stored_files()? == before);
        let after = ctl.files_for(&p, &before)?;
        fs::write(ctl.journal_path(), serde_json::to_vec(&(&before, &after))?)?;
        fs::write(ctl.system_path(), after.rules.as_ref().unwrap())?;
        ctl.initialize_system_files()?;
        assert!(ctl.stored_files()? == after && !ctl.journal_path().exists());
        Ok(())
    }

    #[test]
    fn divergent_old_catalogs_and_missing_referenced_files_are_reported() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        let rules = r#"[{"outbound":"其他"}]"#;
        fs::write(ctl.system_path(), rules)?;
        assert!(ctl.initialize_system_files().is_err());
        assert_eq!(ctl.personal_text()?, DEFAULT_PROFILE);
        assert_eq!(fs::read_to_string(ctl.system_path())?, rules);
        fs::remove_file(ctl.system_path())?;
        ctl.initialize_system_files()?;
        fs::remove_file(ctl.system_path())?;
        assert!(ctl.profile().err().unwrap().to_string().contains(FILE));
        fs::write(ctl.system_path(), "{")?;
        assert!(ctl.profile().err().unwrap().to_string().contains(FILE));
        Ok(())
    }
}
