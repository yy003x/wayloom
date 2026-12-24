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
const TRANSACTION_FILE_ALIAS: &str = "system_rules.json";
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

fn expand_catalog(raw: &str, require_reference: bool, read: impl FnOnce() -> Result<Vec<Rule>>) -> Result<String> {
    let raw = raw.trim_start_matches('\u{feff}');
    let Ok(mut doc) = serde_json::from_str::<Value>(raw) else {
        return Ok(raw.to_owned());
    };
    if !uses_system_file(&doc)? {
        ensure!(!require_reference, "个人配置必须引用 {FILE}，请在配置编辑器中修复");
        return Ok(raw.to_owned());
    }
    ensure!(
        doc.get("internal_rules").is_none(),
        "请先在「飞连内网」核对独立清单，再在个人配置编辑器移出 internal_rules"
    );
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
        let text = self.expanded_personal()?;
        if let Ok(mut profile) = serde_json::from_str::<Profile>(&text)
            && profile.upgrade_service_policy() {
            return Ok(serde_json::to_string_pretty(&profile)?);
        }
        Ok(text)
    }

    fn expanded_personal(&self) -> Result<String> {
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

    pub(crate) fn installed_rule_pack(&self) -> Result<Option<crate::rule_data::Selection>> {
        // 个人编辑器允许修复损坏的 JSON。能解析时仅从磁盘读取规则包选择，忽略草稿中的替换。
        let Ok(mut doc) = serde_json::from_str::<Value>(self.personal.trim_start_matches('\u{feff}')) else {
            return Ok(None);
        };
        match doc.get_mut("rule_pack") {
            Some(pack) => Ok(serde_json::from_value(pack.take())?),
            None => Ok(None),
        }
    }

    fn catalog(&self) -> Result<(Profile, String, Option<String>)> {
        let mut doc: Value = serde_json::from_str(self.personal.trim_start_matches('\u{feff}'))?;
        ensure!(uses_system_file(&doc)?, "个人配置必须引用 {FILE}");
        ensure!(doc.get("internal_rules").is_none(), "请先在个人配置编辑器核对 internal_rules");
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
    }

    fn catalog_revision(&self) -> Result<String> {
        let raw = self.rules.as_deref().context("找不到 system-rules.json")?;
        let doc: Value = serde_json::from_str(self.personal.trim_start_matches('\u{feff}'))?;
        Ok(if let Some(pack)=doc.get("rule_pack") {
            crate::profile_revision(&format!("{pack}\n{raw}"))
        } else { crate::profile_revision(raw) })
    }

    pub(crate) fn update_rules(&self, change: crate::rule_update::Update) -> Result<Profile> {
        ensure!(change.base == self.catalog_revision()?, "系统规则已修改，请重新读取");
        let (profile, _, issue) = self.catalog()?;
        ensure!(!change.automatic || issue.is_none(), "本地系统分类损坏，请手动导入规则包");
        change.apply(profile)
    }

    pub(crate) fn edit_catalog(&self, base: &str, rules: Vec<Rule>) -> Result<Profile> {
        let (mut profile, _, _) = self.catalog()?;
        ensure!(
            base == self.catalog_revision()?,
            "系统服务规则已被修改，请重新读取并合并编辑"
        );
        profile.import_service_rules(rules);
        Ok(profile)
    }
}

impl Controller {
    pub(crate) fn retain_personal_checks(doc: &mut Value) {
        let Some(checks) = doc.get_mut("tun_checks").and_then(Value::as_object_mut) else {
            return;
        };
        checks.remove("company_url");
        if checks.get("public_url").and_then(Value::as_str) == Some(crate::config::DEFAULT_PUBLIC_URL) {
            checks.remove("public_url");
        }
        if checks.is_empty() {
            doc.as_object_mut().unwrap().remove("tun_checks");
        }
    }

    pub(crate) fn personal_editor_text(&self, raw: &str) -> Result<String> {
        if let Ok(mut doc) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
            && doc.get("internal_rules").is_none() && uses_system_file(&doc)? {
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

    // 调用方持有配置锁。中断的两文件写入必须先完成，才能接受新的编辑。
    pub fn initialize_system_files(&self) -> Result<()> {
        if let Some(text) = optional(&self.journal_path())? {
            let (before, after): (ProfileFiles, ProfileFiles) = serde_json::from_str(&text)?;
            let mut target = None;
            for state in [&before, &after] {
                // 修复和撤回修复使用同一事务格式，原始坏文本可以位于任一侧。
                if let Ok(doc) = serde_json::from_str::<Value>(state.personal.trim_start_matches('\u{feff}'))
                    && let Some(reference) = doc.get(REFERENCE)
                {
                    let name = match reference.as_str() {
                        Some(FILE) => FILE,
                        Some(TRANSACTION_FILE_ALIAS) => TRANSACTION_FILE_ALIAS,
                        _ => anyhow::bail!("规则事务的目标无效，应引用 {FILE}"),
                    };
                    ensure!(target.is_none_or(|old| old == name), "规则事务引用了不同的文件");
                    target = Some(name);
                }
            }
            let name = target.with_context(|| format!("规则事务缺少引用 {FILE} 的配置"))?;
            self.publish_files(&before, &after, name)?;
            fs::remove_file(self.journal_path())?;
        }
        self.create_default_profile()?;
        let personal = fs::read_to_string(self.profile_location())?;
        if let Ok(mut doc) = serde_json::from_str::<Value>(personal.trim_start_matches('\u{feff}')) {
            if doc[REFERENCE] == TRANSACTION_FILE_ALIAS {
                ensure!(doc.get("service_rules").is_none(), "个人配置同时包含服务分类和文件引用");
                self.finish_catalog_rename(&personal, &mut doc)?;
            }
            self.migrate_company_url(&mut doc)?;
            // 缺少引用的草稿交给个人编辑器，显式的其他文件名仍不可作读写目标。
            if uses_system_file(&doc)? && doc.get("service_policy").is_none() && doc["service_groups"].is_object() {
                let files = self.stored_files()?;
                // 损坏的分类仍可在桌面编辑器中打开；只迁移能完整读取的配置。
                if let Ok(text) = files.expanded_personal()
                    && let Ok(mut profile) = serde_json::from_str::<Profile>(&text)
                    && profile.upgrade_service_policy() {
                    self.replace_files(&files, &self.files_for(&profile, &files)?)?;
                }
            }
        }
        Ok(())
    }

    fn finish_catalog_rename(&self, personal: &str, doc: &mut Value) -> Result<()> {
        let old = self.profile_location().with_file_name(TRANSACTION_FILE_ALIAS);
        let new = self.system_path();
        if let Some(source) = optional(&old)? {
            ensure!(!new.is_symlink(), "分类迁移目标是符号链接，请核对 {}", new.display());
            if let Some(existing) = optional(&new)? {
                let parse = |s: &str| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}'));
                ensure!(
                    source == existing || matches!((parse(&source), parse(&existing)), (Ok(a), Ok(b)) if a == b),
                    "{} 与 {} 内容不同，请核对两份文件", old.display(), new.display()
                );
            } else {
                let mut copy = tempfile::NamedTempFile::new_in(new.parent().context("缺少配置目录")?)?;
                copy.write_all(source.as_bytes())?;
                copy.as_file().sync_all()?;
                copy.persist_noclobber(&new)?;
            }
            ensure!(optional(&old)?.as_deref() == Some(&source), "{} 已改变，请重新读取", old.display());
            fs::remove_file(&old)?;
        }
        // 分类已发布后再切换引用；两步之间退出时仍能继续处理。
        ensure!(new.is_file(), "找不到 {} 或 {}", old.display(), new.display());
        ensure!(fs::read_to_string(self.profile_location())? == personal, "个人配置已改变，请重新读取");
        doc[REFERENCE] = json!(FILE);
        private_write(self.profile_location(), &serde_json::to_vec_pretty(doc)?)
    }

    fn split_document(&self, mut doc: Value, before: &ProfileFiles) -> Result<ProfileFiles> {
        ensure!(
            doc.get(REFERENCE).is_none(),
            "候选配置需要包含完整的服务分类"
        );
        Self::retain_personal_checks(&mut doc);
        let mut previous = serde_json::from_str::<Value>(before.personal.trim_start_matches('\u{feff}')).ok();
        if let Some(legacy) = previous.as_ref().and_then(|p| p.pointer("/tun_checks/company_url"))
            && !legacy.is_null() {
            // 旧清单损坏或尚不能拆分时，其他配置的保存不能丢掉等待迁移的地址。
            let stored = optional(&self.corp_path())?;
            if !stored.is_some_and(|text| crate::corplink::CorpRules::parse(&text).is_ok()) {
                doc["tun_checks"]["company_url"] = legacy.clone();
            }
        }
        let obj = doc.as_object_mut().context("个人配置必须为对象")?;
        ensure!(obj.get("internal_rules").is_none(), "请在「飞连内网」编辑 corplink-rules.json");
        let rules = match obj.remove("service_rules") {
            Some(value) => {
                let proposed: Vec<Rule> = serde_json::from_value(value.clone())?;
                let same = before.rules.as_deref().is_some_and(|text|
                    serde_json::from_str::<Vec<Rule>>(text.trim_start_matches('\u{feff}'))
                        .is_ok_and(|existing| existing == proposed));
                if same { before.rules.clone() } else { Some(serde_json::to_string_pretty(&value)?) }
            }
            None => anyhow::bail!("候选配置缺少已校验的服务分类"),
        };
        // 分类单独修改时保留个人文件原文，已打开的个人编辑器仍可提交。
        let unchanged = match previous.as_mut().and_then(Value::as_object_mut) {
            Some(fields) if fields.get(REFERENCE) == Some(&json!(FILE)) && !fields.contains_key("internal_rules")
                && fields.get("tun_checks").and_then(|checks| checks.get("company_url")).is_none() => {
                fields.remove(REFERENCE);
                let normalize = |value| -> Result<Value> {
                    Ok(serde_json::to_value(serde_json::from_value::<Profile>(value)?)?)
                };
                matches!((normalize(Value::Object(fields.clone())), normalize(doc.clone())),
                    (Ok(a), Ok(b)) if a == b)
            }
            _ => false,
        };
        doc[REFERENCE] = json!(FILE);
        Ok(ProfileFiles {
            personal: if unchanged { before.personal.clone() } else { serde_json::to_string_pretty(&doc)? },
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
        let (_, text, issue) = files.catalog()?;
        Ok(
            json!({"path":self.system_path(),"base":files.catalog_revision()?,"text":text,"issue":issue}),
        )
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::{config::DEFAULT_PROFILE, edit::PanelEdit};
    const UNSUPPORTED_FILE: &str = "other.json";

    #[test]
    fn public_probe_defaults_and_overrides_survive_profile_saves() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = crate::platform::storage::open(home.path())?;
        let default_url = crate::config::DEFAULT_PUBLIC_URL;
        assert_eq!(ctl.profile()?.tun_checks.public_url, default_url);

        let other_checks = json!({"domestic_url": "https://domestic.example/health", "required": ["public"]});
        let custom_url = "https://probe.example/health";
        let mut custom_checks = other_checks.clone();
        custom_checks["public_url"] = json!(custom_url);
        for (checks, expected_url) in [
            (&other_checks, default_url),
            (&custom_checks, custom_url),
            (&other_checks, default_url),
        ] {
            let before = ctl.stored_files()?;
            let mut draft: Value = serde_json::from_str(&before.personal)?;
            draft["tun_checks"] = checks.clone();
            let candidate = PanelEdit::Replace {
                base: before.personal.clone(),
                text: draft.to_string(),
            }.merge_personal(&ctl)?;
            ctl.with_saved_profile(&before, Some(&candidate), || Ok(()))?;
            let saved: Value = serde_json::from_str(&ctl.personal_text()?)?;
            assert_eq!(&saved["tun_checks"], checks);
            let profile = ctl.profile()?;
            assert_eq!(profile.tun_checks.required_targets(profile.mode).next(), Some(("其他", expected_url)));
        }
        Ok(())
    }

    #[test]
    fn interrupted_catalog_rename_replays_before_switching_the_reference() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = crate::platform::storage::open(home.path())?;
        let alias = ctl.profile_location().with_file_name(TRANSACTION_FILE_ALIAS);
        let mut doc: Value = serde_json::from_str(&ctl.personal_text()?)?;
        doc[REFERENCE] = json!(TRANSACTION_FILE_ALIAS);
        let before = ProfileFiles { personal: doc.to_string(), rules: Some("[]".into()) };
        doc["mixed_port"] = json!(12080);
        let rules = r#"[{"domain":["alias.test"],"outbound":"Models"}]"#;
        let after = ProfileFiles { personal: doc.to_string(), rules: Some(rules.into()) };
        fs::write(ctl.profile_location(), &before.personal)?;
        fs::write(ctl.journal_path(), serde_json::to_vec(&(&before, &after))?)?;
        fs::write(&alias, "[external")?;
        assert!(ctl.initialize_system_files().is_err());
        assert!(ctl.journal_path().is_file());
        assert_eq!(ctl.personal_text()?, before.personal);
        fs::write(&alias, rules)?;
        // 事务的规则已发布，个人文件仍待重放；同名目标有不同内容时两份都保留。
        assert!(ctl.initialize_system_files().is_err());
        assert_eq!(ctl.personal_text()?, after.personal);
        assert_eq!(fs::read_to_string(&alias)?, rules);
        assert_eq!(fs::read_to_string(ctl.system_path())?, "[]");
        fs::remove_file(ctl.system_path())?;
        ctl.initialize_system_files()?;
        ctl.initialize_system_files()?;
        assert_eq!(ctl.profile()?.mixed_port, 12080);
        assert_eq!(serde_json::from_str::<Value>(&ctl.personal_text()?)?[REFERENCE], FILE);
        assert_eq!(fs::read_to_string(ctl.system_path())?, rules);
        assert!(!alias.exists() && !ctl.journal_path().exists());
        Ok(())
    }

    #[test]
    fn embedded_company_rules_survive_opening_the_list_and_repairing_the_profile() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = crate::platform::storage::open(home.path())?;
        let mut personal: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        personal["internal_rules"] = json!([{"domain_suffix":["office.test"],"outbound":"direct"}]);
        fs::write(ctl.profile_location(), personal.to_string())?;
        fs::remove_file(ctl.system_path())?;
        let before = ctl.desktop_profile()?;
        let list = ctl.initialize_corp_document()?;
        let parsed: Value = serde_json::from_str(list["text"].as_str().unwrap())?;
        assert_eq!(parsed["direct_domain_suffix"], json!(["office.test"]));
        assert_eq!(ctl.desktop_profile()?["local_rules"][0]["domain_suffix"],
                   before["local_rules"][0]["domain_suffix"]);
        fs::remove_file(ctl.corp_path())?;
        personal["internal_rules"][0]["network"] = json!("udp");
        fs::write(ctl.profile_location(), personal.to_string())?;
        assert!(ctl.initialize_corp_document().is_err());
        assert!(!ctl.corp_path().exists());

        personal.as_object_mut().unwrap().remove("service_rules");
        personal[REFERENCE] = json!(FILE);
        let raw = personal.to_string();
        fs::write(ctl.profile_location(), &raw)?;
        fs::write(ctl.system_path(), "[]")?;
        let reopened = crate::platform::storage::open(home.path())?;
        assert!(reopened.desktop_profile().is_err());
        let editor = reopened.desktop_action("editor-profile", Value::Null)?;
        assert_eq!(editor["text"], raw);
        personal.as_object_mut().unwrap().remove("internal_rules");
        let edit = PanelEdit::Replace { base: raw, text: personal.to_string() };
        let candidate = edit.merge_personal(&reopened)?;
        reopened.with_saved_profile(&reopened.stored_files()?, Some(&candidate), || Ok(()))?;
        assert!(reopened.desktop_profile().is_ok());
        Ok(())
    }

    #[test]
    fn draft_templates_can_run_while_the_personal_file_is_broken() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = crate::platform::storage::open(home.path())?;
        fs::write(ctl.profile_location(), "{")?;
        fs::write(ctl.system_path(), "[broken")?;
        let apply = |template| ctl.desktop_action("template", json!({"text":DEFAULT_PROFILE, "template":template}));
        for template in ["basic", "china"] {
            assert!(apply(template)?.is_string());
        }
        assert!(apply("services").is_err());
        fs::write(ctl.system_path(), crate::config::PUBLISHED_SERVICE_RULES.as_str())?;
        assert!(apply("services")?.is_string());
        assert_eq!(ctl.personal_text()?, "{");
        Ok(())
    }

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
    fn invalid_legacy_company_url_leaves_both_files_intact() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        ctl.initialize_system_files()?;
        ctl.initialize_corp_document()?;
        let rules = fs::read(ctl.corp_path())?;
        let mut personal: Value = serde_json::from_str(&ctl.personal_text()?)?;
        personal["tun_checks"]["company_url"] = json!("https://corp.example:abc/");
        let original = serde_json::to_vec(&personal)?;
        fs::write(ctl.profile_location(), &original)?;
        let error = ctl.initialize_system_files().unwrap_err();
        assert!(error.to_string().contains("tun_checks.company_url"));
        assert_eq!(fs::read(ctl.profile_location())?, original);
        assert_eq!(fs::read(ctl.corp_path())?, rules);
        Ok(())
    }

    #[test]
    fn independent_other_pin_survives_until_first_catalog_import() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        ctl.initialize_system_files()?;
        let mut doc: Value = serde_json::from_str(&ctl.personal_text()?)?;
        doc["nodes"] = json!([{"tag":"west","server":"192.0.2.1","port":1080}]);
        doc["service_groups"] = json!({"Other":"west"});
        doc["rules"] = json!([{"domain":["mine.test"],"outbound":"service:Other"}]);
        fs::write(ctl.profile_location(), doc.to_string())?;
        ctl.initialize_system_files()?;
        let mut p = ctl.profile()?;
        assert!(p.service_policy.is_none());
        assert_eq!(p.routes.personal[0].outbound, "service:Other");
        assert_eq!(p.with_services()?.routes.personal[0].outbound, "Other");
        p.import_service_rules(serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?);
        p.validate()?;
        let pins = p.service_groups.as_ref().unwrap();
        assert_eq!(pins["Other"], "west");
        assert_eq!(pins["Mainland"], "direct");
        assert_eq!(p.fallback, "direct");
        assert_eq!(p.with_services()?.fallback, "Other");
        Ok(())
    }

    #[test]
    fn upgrade_preserves_routes_and_leaves_the_separate_catalog_intact() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc.as_object_mut().unwrap().remove("service_rules");
        doc[REFERENCE] = json!(FILE);
        doc["nodes"] = json!([{"tag":"Other","server":"192.0.2.1","port":1080}]);
        doc["groups"] = json!([
            {"tag":"Travel","outbounds":["Other"],"selected":"Other"},
            {"tag":"nested","outbounds":["wayloom-Other-1","direct"],"selected":"wayloom-Other-1"}
        ]);
        doc["selected"] = json!("Travel");
        doc["final"] = json!("selected");
        doc["service_groups"] = json!({"Models":"direct","Other":"direct"});
        fs::write(ctl.profile_location(), doc.to_string())?;
        fs::write(ctl.system_path(), crate::config::PUBLISHED_SERVICE_RULES.as_str())?;
        ctl.initialize_system_files()?;
        let saved = ctl.stored_files()?;
        let p = saved.profile()?;
        p.validate()?;
        assert_eq!(p.fallback, "direct");
        assert_eq!(p.rule_lookup_outlet(), "selected");
        assert_eq!(p.service_groups.as_ref().unwrap(), &std::collections::BTreeMap::from([
            ("Anthropic".into(), "selected".into()), ("Models".into(), "direct".into()),
            ("Mainland".into(), "direct".into()), ("Overseas".into(), "Travel".into())
        ]));
        assert_eq!(p.groups[0].selected, "Other");
        assert_eq!(p.groups[1].outbounds, ["direct"]);
        let aliases = p.service_tags();
        assert_eq!(p.service_target("Anthropic", &aliases), Some("selected"));
        assert_eq!(p.service_target("Other", &aliases), Some("direct"));
        assert_eq!(saved.rules.as_deref(), Some(crate::config::PUBLISHED_SERVICE_RULES.as_str()));
        ctl.initialize_system_files()?;
        assert!(ctl.stored_files()? == saved);
        let edit: crate::edit::PanelEdit = serde_json::from_value(json!({"changes":{"final":"Travel"}}))?;
        let next = edit.merge_personal(&ctl)?;
        next.validate()?;
        assert_eq!(next.rule_lookup_outlet(), "Travel");
        assert_eq!(next.service_target("Anthropic", &aliases), Some("selected"));
        assert_eq!(next.service_target("Other", &aliases), Some("Travel"));
        Ok(())
    }

    #[test]
    fn replacing_catalog_keeps_pinned_outlets_and_personal_tag_collisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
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
        let next = files.edit_catalog(&files.catalog_revision()?, serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?)?;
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
            rules: Some(r#"[{"outbound":"其他默认"}]"#.into()),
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
    fn split_rules_use_the_same_priority_in_lookup_and_overview() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut old: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        old["rule_pack"] = json!(crate::rule_data::test_selection());
        old["rules"] = json!([
            {"domain":["api.corp.test"],"network":"tcp","outbound":"direct"},
            {"source":"import","domain":["subscription.test"],"outbound":"direct"}
        ]);
        old["system_rules"] = json!([{"domain":["template.test"],"action":"reject"}]);
        old["service_groups"] = json!({"Models":"direct"});
        old["service_rules"] = json!([
            {"label":"私有分类","domain_suffix":["corp.test","models.wayloom-check.net","template.test","subscription.test"],"outbound":"AI模型"},
            {"outbound":"其他默认"}
        ]);
        ctl.initialize_system_files()?;
        ctl.persist_complete_profile(&old.to_string())?;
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
        ctl.initialize_system_files()?;
        ctl.initialize_corp_document()?;
        let personal = ctl.desktop_action("editor-profile", Value::Null)?;
        let draft: Value = serde_json::from_str(personal["text"].as_str().unwrap())?;
        assert!(draft.get("service_rules").is_none() && draft.get("internal_rules").is_none());
        let catalog = ctl.system_document()?;
        let rules = json!([{"domain_suffix":["example.test"],"outbound":"AI模型"}]);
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
            "rules":[{"outbound":"其他默认"},{"outbound":"AI模型","domain":["example.org"]}]}});
        // 只验证候选配置，避免在临时目录查询或接管宿主机的 launchd 服务。
        let rejected = ctl.validate_personal_with_corp(&merge(invalid)?).unwrap_err();
        assert!(rejected.to_string().contains("末尾"), "{rejected:#}");
        assert!(ctl.stored_files()? == before);
        let corp_base = ctl.corp_document()?["base"].clone();
        let changed_corp = r#"{"domain_suffix":["corp.example.org"],"ip_cidr":[]}"#;
        fs::write(ctl.corp_path(), changed_corp)?;
        let stale = json!({"base":corp_base,"text":changed_corp});
        let rejected = ctl.prepare_corp_edit(serde_json::from_value(stale)?)
            .err().context("应拒绝过期的内网清单")?;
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

}
