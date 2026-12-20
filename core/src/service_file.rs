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
    pub(crate) personal: String,
    rules: Option<String>,
}

fn uses_system_file(doc: &Value) -> Result<bool> {
    let Some(reference) = doc.get(REFERENCE) else {
        return Ok(false);
    };
    ensure!(
        reference == FILE && doc.get("service_rules").is_none(),
        "个人配置的 service_rules_file 必须为 {FILE}，不能同时包含 service_rules"
    );
    Ok(true)
}

// 只有迁移入口接受历史文件名。事务的两个快照必须指向同一个规则文件。
fn migration_reference(doc: &Value) -> Result<Option<&'static str>> {
    if doc[REFERENCE] == OLD_FILE {
        ensure!(
            doc.get("service_rules").is_none(),
            "个人配置不能同时包含 service_rules_file 和 service_rules"
        );
        return Ok(Some(OLD_FILE));
    }
    Ok(uses_system_file(doc)?.then_some(FILE))
}

fn expand_catalog(raw: &str, require_reference: bool, read: impl FnOnce() -> Result<Vec<Rule>>) -> Result<String> {
    let raw = raw.trim_start_matches('\u{feff}');
    let Ok(mut doc) = serde_json::from_str::<Value>(raw) else {
        return Ok(raw.to_owned());
    };
    if !uses_system_file(&doc)? {
        ensure!(!require_reference, "个人配置必须引用 {FILE}，请在配置编辑器中修复");
        return Ok(raw.to_owned());
    }
    let rules = read()?;
    doc.as_object_mut().unwrap().remove(REFERENCE);
    doc["service_rules"] = json!(rules);
    Ok(serde_json::to_string_pretty(&doc)?)
}

impl ProfileFiles {
    fn rules(&self) -> Result<Vec<Rule>> {
        let text = self.rules.as_deref().context("找不到 system-rules.json")?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).context("无法解析 system-rules.json")
    }

    pub(crate) fn resolve(&self, raw: &str) -> Result<String> {
        expand_catalog(raw, false, || self.rules())
    }

    pub(crate) fn resolved_personal(&self) -> Result<String> {
        // 独立分类存在时，运行入口不能把缺少引用的个人文件当作完整候选配置。
        expand_catalog(&self.personal, self.rules.is_some(), || self.rules())
    }

    pub(crate) fn retained_rules(&self) -> Result<Vec<Rule>> {
        if self.rules.is_none()
            && let Ok(stored) = serde_json::from_str::<Profile>(self.personal.trim_start_matches('\u{feff}'))
            && let Some(rules) = stored.service_rules {
            return Ok(rules);
        }
        self.rules()
    }

    pub(crate) fn profile(&self) -> Result<Profile> {
        Ok(serde_json::from_str(&self.resolved_personal()?)?)
    }

    fn catalog(&self) -> Result<(Profile, String, Option<String>)> {
        let mut doc: Value = serde_json::from_str(self.personal.trim_start_matches('\u{feff}'))?;
        if uses_system_file(&doc)? {
            doc.as_object_mut().unwrap().remove(REFERENCE);
            let mut profile: Profile = serde_json::from_value(doc)?;
            let raw = self.rules.as_deref().context("找不到 system-rules.json")?;
            let text = raw.trim_start_matches('\u{feff}');
            let issue = match serde_json::from_str(text) {
                Ok(rules) => {
                    profile.service_rules = Some(rules);
                    None
                }
                Err(e) => Some(format!("无法解析 {FILE}：{e}")),
            };
            Ok((profile, text.to_owned(), issue))
        } else {
            let profile: Profile = serde_json::from_value(doc)?;
            let text =
                serde_json::to_string_pretty(profile.service_rules.as_deref().unwrap_or_default())?;
            Ok((profile, text, None))
        }
    }

    fn catalog_revision(&self, profile: &Profile) -> Result<String> {
        if Controller::references_system_file(&self.personal) {
            return Ok(crate::profile_revision(
                self.rules.as_deref().context("找不到 system-rules.json")?,
            ));
        }
        Ok(crate::profile_revision(&serde_json::to_string(
            &profile.service_rules,
        )?))
    }

    pub(crate) fn edit_catalog(&self, base: &str, rules: Vec<Rule>) -> Result<Profile> {
        let (mut profile, _, _) = self.catalog()?;
        ensure!(
            base == self.catalog_revision(&profile)?,
            "系统服务规则已被修改，请重新读取并合并编辑"
        );
        profile.import_service_rules(rules);
        Ok(profile)
    }
}

impl Controller {
    pub(crate) fn personal_editor_text(&self, raw: &str) -> Result<String> {
        if let Ok(mut doc) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
            && uses_system_file(&doc)? {
            doc.as_object_mut().unwrap().remove(REFERENCE);
            if let Ok(profile) = serde_json::from_value::<Profile>(doc) {
                return Ok(String::from_utf8(Self::separate_profile_bytes(&profile)?)?);
            }
        }
        Ok(raw.to_owned())
    }

    pub fn profile_text(&self) -> Result<String> {
        self.stored_files()?.resolved_personal()
    }
    pub(crate) fn system_path(&self) -> PathBuf {
        self.profile_location().with_file_name(FILE)
    }

    fn journal_path(&self) -> PathBuf {
        self.profile_location()
            .with_file_name(".system-rules-transaction.json")
    }

    pub(crate) fn stored_files(&self) -> Result<ProfileFiles> {
        #[cfg(target_os = "macos")]
        self.require_profile()?;
        Ok(ProfileFiles {
            personal: fs::read_to_string(self.profile_location())?,
            rules: optional(&self.system_path())?,
        })
    }

    pub(crate) fn resolve_service_file(&self, raw: String) -> Result<String> {
        expand_catalog(&raw, false, || {
            let path = self.system_path();
            let text = fs::read_to_string(&path)
                .with_context(|| format!("无法读取 {}", path.display()))?;
            serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .with_context(|| format!("无法解析 {}", path.display()))
        })
    }

    pub(crate) fn references_system_file(raw: &str) -> bool {
        serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
            .ok()
            .is_some_and(|p| p.get(REFERENCE).is_some())
    }

    pub fn create_default_profile(&self) -> Result<()> {
        // Windows 会话取得配置锁前也会打开布局；事务未重放时应保留磁盘现场。
        if self.profile_location().try_exists()? || self.journal_path().try_exists()? {
            return Ok(());
        }
        let mut doc: Value = serde_json::from_str(crate::config::DEFAULT_PROFILE)?;
        let rules = doc.as_object_mut().context("个人配置必须为对象")?
            .remove("service_rules").context("默认配置缺少服务分类")?;
        doc[REFERENCE] = json!(FILE);
        let create = |path: &Path, data: Vec<u8>| -> Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少配置目录")?)?;
            file.write_all(&data)?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(path) {
                Ok(_) => Ok(()),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(e) => Err(e.into()),
            }
        };
        create(&self.system_path(), serde_json::to_vec_pretty(&rules)?)?;
        create(self.profile_location(), serde_json::to_vec_pretty(&doc)?)
    }

    // 调用方持有平台配置锁。首次迁移只移动既有数组，不导入远端，也不重新分类。
    pub fn initialize_system_files(&self) -> Result<()> {
        if let Some(text) = optional(&self.journal_path())? {
            let (before, after): (ProfileFiles, ProfileFiles) = serde_json::from_str(&text)?;
            let mut target = None;
            for state in [&before, &after] {
                if let Ok(doc) = serde_json::from_str(state.personal.trim_start_matches('\u{feff}'))
                    && let Some(name) = migration_reference(&doc)?
                {
                    ensure!(
                        target.is_none_or(|old| old == name),
                        "规则事务引用了不同的文件"
                    );
                    target = Some(name);
                }
            }
            self.publish_files(&before, &after, target.context("规则事务缺少有效的规则文件引用")?)?;
            fs::remove_file(self.journal_path())?;
        }
        self.create_default_profile()?;
        let personal = fs::read_to_string(self.profile_location())?;
        let Ok(mut doc) = serde_json::from_str::<Value>(personal.trim_start_matches('\u{feff}'))
        else {
            return Ok(());
        };
        self.migrate_rule_filename(&personal, &mut doc)?;
        if uses_system_file(&doc)? {
            return Ok(());
        }
        if !doc.get("service_rules").is_some_and(Value::is_array) {
            return Ok(());
        }
        let before = ProfileFiles {
            personal,
            rules: optional(&self.system_path())?,
        };
        if before.rules.is_some() {
            // 让编辑器读取原文，待保存时再确认要使用的独立分类。
            return Ok(());
        }
        let after = self.split_document(doc, &before)?;
        self.replace_files(&before, &after)
    }

    fn migrate_rule_filename(&self, personal: &str, doc: &mut Value) -> Result<()> {
        let reference = migration_reference(doc)?;
        let old_path = self.profile_location().with_file_name(OLD_FILE);
        let legacy = optional(&old_path)?;
        if let Some(old) = &legacy {
            let canonical = self.system_path();
            let parse = |s: &str| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}'));
            if let Some(inline) = doc.get("service_rules").filter(|v| v.is_array()) {
                ensure!(
                    parse(old)? == *inline,
                    "{OLD_FILE} 与个人配置的旧分类不同，已保留原文件"
                );
            }
            if let Some(new) = optional(&canonical)? {
                ensure!(
                    *old == new || parse(old)? == parse(&new)?,
                    "{OLD_FILE} 与 {FILE} 内容不同，已保留两份文件"
                );
            } else {
                let mut tmp =
                    tempfile::NamedTempFile::new_in(old_path.parent().context("缺少配置目录")?)?;
                tmp.write_all(old.as_bytes())?;
                tmp.as_file().sync_all()?;
                tmp.persist_noclobber(canonical)?;
            }
        }
        if reference == Some(OLD_FILE) {
            ensure!(self.system_path().is_file(), "找不到 {OLD_FILE} 或 {FILE}");
            ensure!(
                fs::read_to_string(self.profile_location())? == personal,
                "个人配置已改变，请重新读取"
            );
            doc[REFERENCE] = json!(FILE);
            private_write(self.profile_location(), &serde_json::to_vec_pretty(doc)?)?;
        }
        // 新文件和引用都已发布后才移除旧副本，中途退出可从上述任一步继续。
        if legacy.is_some() {
            ensure!(
                optional(&old_path)? == legacy,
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
        let separate = match &old {
            Some(doc) => uses_system_file(doc)?,
            None => false,
        };
        ensure!(separate || before.rules.is_none() || doc.get("service_rules").is_some_and(Value::is_array),
            "候选配置缺少已校验的服务分类");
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

    #[cfg(windows)]
    pub fn profile_files_json(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.stored_files()?)?)
    }

    #[cfg(windows)]
    pub fn commit_profile_files(&self, input: &str) -> Result<String> {
        let (before, text): (ProfileFiles, String) = serde_json::from_str(input)?;
        let after = self.split_document(serde_json::from_str(&text)?, &before)?;
        let result = serde_json::to_string(&after)?;
        self.replace_files(&before, &after)?;
        Ok(result)
    }

    #[cfg(windows)]
    pub fn restore_profile_files(&self, input: &str) -> Result<()> {
        let (current, previous): (ProfileFiles, ProfileFiles) = serde_json::from_str(input)?;
        self.replace_files(&current, &previous)
    }

    fn publish_files(&self, before: &ProfileFiles, after: &ProfileFiles, name: &str) -> Result<()> {
        // 固定两个目标，恢复时允许已经写完的一项，遇到外部编辑则停止。
        let targets = [
            (
                self.profile_location().with_file_name(name),
                before.rules.as_deref(),
                after.rules.as_deref(),
            ),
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
        ensure!(
            self.stored_files()? == *before,
            "配置已被其他入口修改，请重新读取"
        );
        if before == after {
            return Ok(());
        }
        let paired = before.personal != after.personal && before.rules != after.rules;
        if paired {
            private_write(&self.journal_path(), &serde_json::to_vec(&(before, after))?)?;
        }
        if let Err(error) = self.publish_files(before, after, FILE) {
            if paired {
                private_write(&self.journal_path(), &serde_json::to_vec(&(after, before))?)?;
                self.publish_files(after, before, FILE)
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
        let files = self.stored_files()?;
        let (profile, text, issue) = files.catalog()?;
        Ok(
            json!({"path":self.system_path(),"base":files.catalog_revision(&profile)?,"text":text,"issue":issue}),
        )
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::{config::DEFAULT_PROFILE, edit::PanelEdit};
    const UNSUPPORTED_FILE: &str = "other.json";

    #[test]
    fn interrupted_split_replays_with_an_embedded_before_image() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        ctl.initialize_system_files()?;
        let after = ctl.stored_files()?;
        let before = ProfileFiles { personal: DEFAULT_PROFILE.into(), rules: None };
        fs::write(ctl.profile_location(), &before.personal)?;
        fs::write(ctl.journal_path(), serde_json::to_vec(&(&before, &after))?)?;
        fs::write(ctl.system_path(), "[external")?;
        assert!(ctl.initialize_system_files().is_err());
        assert_eq!(ctl.personal_text()?, before.personal);
        assert!(ctl.journal_path().exists());
        fs::write(ctl.system_path(), after.rules.as_ref().unwrap())?;
        ctl.initialize_system_files()?;
        assert!(ctl.stored_files()? == after);
        assert!(!ctl.journal_path().exists());
        Ok(())
    }

    #[test]
    fn editor_repairs_personal_data_with_the_catalog_used_for_validation() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = crate::platform::storage::open(home.path())?;
        let mut draft: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        draft.as_object_mut().unwrap().remove("service_rules");
        let rules = r#"[{"domain":["model.test"],"outbound":"Models"}]"#;
        for raw in [draft.to_string(), DEFAULT_PROFILE.to_owned(), "{broken".into()] {
            fs::write(ctl.profile_location(), &raw)?;
            fs::write(ctl.system_path(), rules)?;
            let reopened = crate::platform::storage::open(home.path())?;
            let editor = reopened.desktop_action("editor-profile", Value::Null)?;
            assert_eq!(editor["text"], raw);
            let replace = || PanelEdit::Replace { base: raw.clone(), text: draft.to_string() };
            let candidate = replace().merge_personal(&reopened)?;
            assert_eq!(serde_json::to_value(&candidate.service_rules)?, serde_json::from_str::<Value>(rules)?);
            reopened.with_saved_profile(&reopened.stored_files()?, Some(&candidate), || Ok(()))?;
            assert!(reopened.profile()?.service_rules == candidate.service_rules);
            assert_eq!(serde_json::from_str::<Value>(&reopened.personal_text()?)?[REFERENCE], FILE);
        }
        fs::write(ctl.profile_location(), "{broken")?;
        for bad in ["[broken", r#"[{"outbound":"unknown-group"}]"#] {
            fs::write(ctl.system_path(), bad)?;
            let edit = PanelEdit::Replace { base: "{broken".into(), text: draft.to_string() };
            assert!(edit.merge_personal(&ctl).is_err());
            assert_eq!(ctl.personal_text()?, "{broken");
            assert_eq!(fs::read_to_string(ctl.system_path())?, bad);
        }
        Ok(())
    }

    #[test]
    fn external_catalog_edit_during_candidate_validation_blocks_publication() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        ctl.initialize_system_files()?;
        let before = ctl.stored_files()?;
        let mut candidate = before.profile()?;
        candidate.mixed_port = 12080;
        candidate.validate()?;
        let external = "[\n]\n";
        fs::write(ctl.system_path(), external)?;
        let err = ctl
            .with_saved_profile(&before, Some(&candidate), || Ok(()))
            .unwrap_err();
        assert!(err.to_string().contains("其他入口修改"));
        assert_eq!(ctl.personal_text()?, before.personal);
        assert_eq!(fs::read_to_string(ctl.system_path())?, external);
        Ok(())
    }

    #[test]
    fn broken_catalog_is_editable_with_raw_version_and_exact_rollback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        ctl.initialize_system_files()?;
        fs::write(ctl.system_path(), "[broken")?;
        assert!(ctl.desktop_profile().is_err());
        let read = || ctl.desktop_action("system-rules-read", Value::Null);
        let draft = read()?;
        assert_eq!(draft["text"], "[broken");
        assert!(draft["issue"].as_str().unwrap().contains("解析"));
        let fix = |doc: &Value| -> Result<Profile> {
            serde_json::from_value::<PanelEdit>(json!({"save_system_rules":{
                "base":doc["base"], "rules":[{"domain":["fixed.test"],"outbound":"Models"}]
            }}))?
            .merge_personal(&ctl)
        };
        fs::write(ctl.system_path(), "[broken\n")?;
        assert!(fix(&draft).is_err());
        let before = ctl.stored_files()?;
        let candidate = fix(&read()?)?;
        candidate.validate()?;
        let aborted: Result<()> =
            ctl.with_saved_profile(&before, Some(&candidate), || anyhow::bail!("取消激活"));
        assert!(aborted.is_err() && ctl.stored_files()? == before);
        ctl.with_saved_profile(&before, Some(&candidate), || Ok(()))?;
        assert!(read()?["issue"].is_null());
        assert_eq!(ctl.desktop_profile()?["imported_service_rule_count"], 1);
        Ok(())
    }

    #[test]
    fn restore_and_personal_edit_validate_the_retained_catalog() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        ctl.initialize_system_files()?;
        let mut backup: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        backup.as_object_mut().unwrap().remove("service_rules");
        let restore = || -> Result<PanelEdit> {
            Ok(PanelEdit::Replace {
                base: ctl.profile_text()?,
                text: backup.to_string(),
            })
        };
        let restored = restore()?.merge_document(&ctl, true)?;
        let expected = ctl.profile()?.service_rules;
        assert!(expected.is_some() && restored.service_rules == expected);
        assert!(restore()?.merge_personal(&ctl)?.service_rules == expected);
        ctl.with_saved_profile(&ctl.stored_files()?, Some(&restored), || Ok(()))?;
        assert!(ctl.profile()?.service_rules == expected);
        Ok(())
    }

    #[test]
    fn importing_other_keeps_an_unpinned_retired_service_from_shadowing_corp_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc["service_rules"] = json!([{"domain":["legacy.test"],"outbound":"Checks"}]);
        doc["rules"] = json!([{"domain":["internal.test"],"outbound":"service:Checks"}]);
        fs::write(ctl.profile_location(), doc.to_string())?;
        fs::write(
            ctl.corp_path(),
            r#"{"domain_suffix":["internal.test"],"ip_cidr":[]}"#,
        )?;
        ctl.initialize_system_files()?;
        let lookup = || {
            ctl.desktop_action(
                "lookup-rule",
                json!({"host":"internal.test","network":"tcp"}),
            )
        };
        assert_eq!(lookup()?["outlet"], "corplink");
        let before = ctl.stored_files()?;
        let rules = serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES)?;
        let p = PanelEdit::ImportSystemRules(rules).merge_files(&ctl, &before, false)?;
        ctl.with_saved_profile(&before, Some(&p), || Ok(()))?;
        assert_eq!(lookup()?["outlet"], "corplink");
        assert_eq!(ctl.profile()?.routes.personal[0].outbound, "service:Checks");
        Ok(())
    }

    #[test]
    fn only_the_canonical_filename_can_supply_service_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut profile: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        profile.as_object_mut().unwrap().remove("service_rules");
        profile[REFERENCE] = json!(UNSUPPORTED_FILE);
        let old_path = dir.path().join(UNSUPPORTED_FILE);
        let rules = "[ { \"outbound\": \"其他\" } ]\n";
        fs::write(ctl.profile_location(), profile.to_string())?;
        fs::write(&old_path, rules)?;
        fs::write(ctl.system_path(), "[]")?;
        assert!(
            ctl.initialize_system_files()
                .unwrap_err()
                .to_string()
                .contains(FILE)
        );
        assert!(ctl.profile_text().is_err());
        assert!(ctl.system_document().is_err());
        assert!(ctl.stored_files()?.profile().is_err());
        profile[REFERENCE] = json!(FILE);
        fs::write(ctl.profile_location(), profile.to_string())?;
        ctl.initialize_system_files()?;
        assert_eq!(ctl.system_document()?["text"], "[]");
        fs::remove_file(ctl.system_path())?;
        ctl.initialize_system_files()?;
        assert!(ctl.profile_text().is_err());
        assert_eq!(fs::read_to_string(old_path)?, rules);
        Ok(())
    }

    #[test]
    fn interrupted_personal_repair_can_finish_or_restore_the_original_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        ctl.initialize_system_files()?;
        let good = ctl.stored_files()?;
        let broken = ProfileFiles { personal: "{incomplete".into(), rules: Some("[bad".into()) };
        for (from, to) in [(&broken, &good), (&good, &broken)] {
            fs::write(ctl.profile_location(), &from.personal)?;
            fs::write(ctl.system_path(), to.rules.as_deref().unwrap())?;
            fs::write(ctl.journal_path(), serde_json::to_vec(&(from, to))?)?;
            ctl.initialize_system_files()?;
            assert!(ctl.stored_files()? == *to);
            assert!(!ctl.journal_path().exists());
        }
        Ok(())
    }

    #[test]
    fn replacing_catalog_keeps_pinned_outlets_and_personal_tag_collisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        fs::write(ctl.profile_location(), DEFAULT_PROFILE)?;
        ctl.initialize_system_files()?;
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc["nodes"] = json!([{"tag":"hk","server":"proxy.example","port":1080},
                              {"tag":"General","server":"other.example","port":1080}]);
        doc["service_groups"] = json!({"General":"hk","AI 模型":"hk"});
        doc["rules"] = json!([{"domain":["pin.test"],"outbound":"service:General"},
                              {"domain":["keep.test"],"outbound":"General"}]);
        doc["service_rules"] = json!([{"domain":["ai.test"],"outbound":"AI 模型"},{"outbound":"其他"}]);
        ctl.persist_complete_profile(&doc.to_string())?;
        let files = ctl.stored_files()?;
        files.profile()?.validate()?;
        let next = files.edit_catalog(&files.catalog_revision(&files.profile()?)?, serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES)?)?;
        next.validate()?;
        let pins = next.service_groups.as_ref().unwrap();
        assert_eq!(pins.get("Models").map(String::as_str), Some("hk"));
        assert!(!pins.contains_key("General"));
        assert_eq!(next.routes.personal[0].outbound, "hk");
        assert_eq!(next.routes.personal[1].outbound, "General");
        assert_eq!(next.service_names().len(), 5);
        Ok(())
    }

    #[test]
    fn unsupported_transaction_cannot_overwrite_the_canonical_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut profile: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        profile.as_object_mut().unwrap().remove("service_rules");
        profile[REFERENCE] = json!(UNSUPPORTED_FILE);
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
        fs::write(ctl.system_path(), "[]")?;
        fs::write(ctl.journal_path(), serde_json::to_vec(&(&before, &after))?)?;
        assert!(
            ctl.initialize_system_files()
                .unwrap_err()
                .to_string()
                .contains(FILE)
        );
        assert!(ctl.stored_files()? == before);
        assert!(ctl.journal_path().exists());
        Ok(())
    }

    #[test]
    fn legacy_transaction_replays_before_checking_catalog_conflicts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctl = Controller::in_directory(temp.path());
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc.as_object_mut().unwrap().remove("service_rules");
        doc[REFERENCE] = json!(OLD_FILE);
        let old = temp.path().join(OLD_FILE);
        let before = ProfileFiles {
            personal: doc.to_string(),
            rules: Some("[]".into()),
        };
        doc["mixed_port"] = json!(12080);
        let rules = "[ { \"outbound\": \"其他\" } ]\n";
        let after = ProfileFiles {
            personal: doc.to_string(),
            rules: Some(rules.into()),
        };
        fs::write(ctl.profile_location(), &before.personal)?;
        fs::write(ctl.journal_path(), serde_json::to_vec(&(&before, &after))?)?;
        fs::write(&old, rules)?;
        fs::write(ctl.system_path(), "[]")?;

        assert!(
            ctl.initialize_system_files()
                .unwrap_err()
                .to_string()
                .contains("内容不同")
        );
        assert!(!ctl.journal_path().exists());
        assert_eq!(ctl.personal_text()?, after.personal);
        assert_eq!(fs::read_to_string(&old)?, rules);
        assert_eq!(fs::read_to_string(ctl.system_path())?, "[]");
        fs::remove_file(ctl.system_path())?;
        ctl.initialize_system_files()?;
        ctl.initialize_system_files()?;
        assert_eq!(ctl.profile()?.mixed_port, 12080);
        assert_eq!(
            serde_json::from_str::<Value>(&ctl.personal_text()?)?[REFERENCE],
            FILE
        );
        assert_eq!(fs::read_to_string(ctl.system_path())?, rules);
        assert!(!old.exists());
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
        ctl.with_saved_profile(&ctl.stored_files()?, Some(&p), || Ok(()))?;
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
        ctl.with_saved_profile(&ctl.stored_files()?, Some(&p), || Ok(()))?;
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
        ctl.with_saved_profile(&ctl.stored_files()?, Some(&p), || Ok(()))?;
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
            ctl.with_saved_profile(&ctl.stored_files()?, Some(&p), || -> Result<()> {
                anyhow::bail!("取消应用")
            })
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
        ctl.initialize_system_files()?;
        assert!(ctl.profile().is_err());
        assert_eq!(ctl.desktop_action("editor-profile", Value::Null)?["text"], DEFAULT_PROFILE);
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
