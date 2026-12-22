use super::{ApplyMode, Controller, storage, storage::private_write};
use crate::{Profile, corplink::CorpEdit};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs;

impl Controller {
    pub(crate) fn read_corp_rules(&self) -> Result<Value> {
        let _lock = self.lock()?;
        self.initialize_corp_document()
    }

    pub(crate) fn submit_corp_rules(&self, request: &Value) -> Result<String> {
        self.panel_update(&json!({"save_corp_rules": request}).to_string())
    }

    // 由 run_change 在持有配置锁的工作进程中调用，覆盖校验、激活和失败恢复。
    pub(super) fn save_corp_rules(&self, edit: CorpEdit) -> Result<String> {
        let files = self.stored_files()?;
        let (profile, text, update_profile) =
            self.prepare_corp_edit_from(edit, files.profile()?)?;
        let new = self.unresolved_snapshot(profile)?;
        self.check_snapshot(&new)?;
        let old = self.last()?;
        self.with_saved_corp_rules(
            &files,
            &text,
            update_profile.then_some(&new.profile),
            || self.activate_profile(&new, ApplyMode::Apply, old),
        )
    }

    fn with_saved_corp_rules<T>(
        &self,
        files: &crate::service_file::ProfileFiles,
        text: &str,
        changed_profile: Option<&Profile>,
        apply: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let path = self.corp_path();
        let previous = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Self::protect_config_transaction()?;
        private_write(&path, text.as_bytes())?;
        // 候选配置含用于校验的内网规则，写入个人文件前剔除。
        let personal = changed_profile.cloned().map(|mut p| {
            p.routes.internal.clear();
            p
        });
        let result = self.with_saved_profile(files, personal.as_ref(), apply);
        if let Err(e) = &result
            && !e.is::<storage::Accepted>()
        {
            ensure!(
                fs::read(&path)? == text.as_bytes(),
                "应用失败（{e:#}），内网规则已被外部修改"
            );
            let rollback = match previous {
                Some(bytes) => private_write(&path, &bytes),
                None => fs::remove_file(&path).map_err(Into::into),
            };
            rollback.with_context(|| format!("应用失败（{e:#}），还原内网规则失败"))?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    #[test]
    fn imported_company_url_follows_the_saved_list_after_reopen() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ctl = storage::open(home.path())?;
        ctl.initialize_corp_document()?;
        let mut personal: Value = serde_json::from_str(&ctl.personal_text()?)?;
        personal["tun_checks"]["company_url"] = json!("https://old.example/health");
        personal["tun_checks"]["required"] = json!(["company"]);
        private_write(ctl.profile_location(), &serde_json::to_vec(&personal)?)?;
        let ctl = storage::open(home.path())?;
        let saved: Value = serde_json::from_str(&ctl.personal_text()?)?;
        let old_site = personal["tun_checks"].as_object_mut().unwrap().remove("company_url").unwrap();
        assert_eq!(saved, personal);
        assert_eq!(ctl.desktop_profile()?["tun_checks"]["company_url"], old_site);

        let mut list = json!({"domain_suffix":["new.example"],"ip_cidr":[]});
        let prepare = |data: &Value| {
            let edit = serde_json::from_value(json!({"base":ctl.corp_document()?["base"], "text":data.to_string()}))?;
            ctl.prepare_corp_edit(edit)
        };
        assert!(prepare(&list).is_err()); // 个人配置仍要求启动时探测企业站点。
        list["tun_checks"] = json!({"company_url":"file:///invalid"});
        assert!(ctl.desktop_action("corp-rules-validate", json!(list.to_string())).is_err());
        list["tun_checks"]["company_url"] = json!("https://new.example/ready");
        let preview = ctl.desktop_action("corp-rules-validate", json!(list.to_string()))?;
        assert_eq!(preview["tun_checks"], list["tun_checks"]);
        assert_eq!(ctl.desktop_profile()?["tun_checks"]["company_url"], old_site);
        let (candidate, text, _) = prepare(&preview)?;
        ctl.with_saved_corp_rules(&ctl.stored_files()?, &text, Some(&candidate), || Ok(()))?;
        let mut disk: Value = serde_json::from_str(&ctl.personal_text()?)?;
        assert!(disk["tun_checks"].get("company_url").is_none());
        // 升级中断时，个人配置若仍有旧值，重开应保留已发布到清单的新地址。
        disk["tun_checks"]["company_url"] = old_site;
        private_write(ctl.profile_location(), &serde_json::to_vec(&disk)?)?;
        let reopened = storage::open(home.path())?;
        let doc: Value = serde_json::from_str(reopened.initialize_corp_document()?["text"].as_str().unwrap())?;
        assert_eq!(doc["tun_checks"], list["tun_checks"]);
        let desktop = reopened.desktop_profile()?;
        assert_eq!(desktop["uses_corplink"], true);
        assert_eq!(desktop["tun_checks"]["company_url"], doc["tun_checks"]["company_url"]);
        let active = reopened.snapshot(reopened.profile()?)?.profile;
        assert_eq!(json!(active.tun_checks.company_url), doc["tun_checks"]["company_url"]);
        let mut personal = reopened.profile()?;
        assert!(personal.tun_checks.company_url.is_none());
        personal.tun_checks.required.clear();
        reopened.with_saved_profile(&reopened.stored_files()?, Some(&personal), || Ok(()))?;
        list.as_object_mut().unwrap().remove("tun_checks");
        let (candidate, text, _) = prepare(&list)?;
        assert!(candidate.tun_checks.company_url.is_none());
        reopened.with_saved_corp_rules(&reopened.stored_files()?, &text, None, || Ok(()))?;
        assert!(storage::open(home.path())?.desktop_profile()?["tun_checks"].get("company_url").is_none());
        Ok(())
    }

    #[test]
    fn forced_quit_preserves_the_running_rule_transaction() -> Result<()> {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        const TRIAL: &str = "WAYLOOM_TEST_RULE_TRANSACTION";
        if let Some(home) = std::env::var_os(TRIAL) {
            let c = storage::open(home.as_ref())?;
            let _lock = c.lock()?;
            let mut profile = c.profile()?;
            profile.mixed_port += 1;
            let changed = c.with_saved_corp_rules(
                &c.stored_files()?,
                "{}",
                Some(&profile),
                || -> Result<()> {
                    fs::write(c.state_dir.join("candidate-written"), [])?;
                    std::io::stdin().read_exact(&mut [0])?;
                    fs::File::open(c.state_dir.join("missing-candidate"))?;
                    Ok(())
                },
            );
            ensure!(changed.is_err(), "未触发文件恢复");
            return Ok(());
        }
        let home = tempfile::tempdir()?;
        let c = storage::open(home.path())?;
        let personal = c.profile_text()?;
        let rules = r#"{"domain":["original.test"]}"#;
        private_write(&c.corp_path(), rules.as_bytes())?;
        let mut group = Command::new("/bin/sleep")
            .arg("10")
            .process_group(0)
            .spawn()?;
        let mut worker = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "platform::corp_rules::tests::forced_quit_preserves_the_running_rule_transaction",
            ])
            .env(TRIAL, home.path())
            .env("WAYLOOM_DESKTOP_MANAGED", "1")
            .process_group(group.id() as i32)
            .stdin(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !c.state_dir.join("candidate-written").exists() {
            ensure!(
                Instant::now() < deadline && worker.try_wait()?.is_none(),
                "候选配置未写入"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // 只向测试创建的宿主进程组发送与托盘强退相同的信号。
        assert_eq!(
            unsafe { libc::kill(-(group.id() as i32), libc::SIGKILL) },
            0
        );
        group.wait()?;
        worker.stdin.take().unwrap().write_all(&[1])?;
        ensure!(worker.wait()?.success(), "持锁事务被宿主中断");
        assert_eq!(fs::read_to_string(c.corp_path())?, rules);
        assert_eq!(c.profile_text()?, personal);
        Ok(())
    }

    #[test]
    fn independent_corp_file_previews_and_rolls_back() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = storage::open(dir.path())?;
        let mut original = c.profile()?;
        original.copy_corp_rule("domain_suffix", "manual.test".into())?;
        let old = serde_json::json!({"domain":["vpn.test"],"domain_suffix":["corp.test"],"ip_cidr":["192.0.2.0/24"],"direct_domain_suffix":["outside.test"]});
        c.persist_complete_profile(&serde_json::to_string(&original)?)?;
        private_write(&c.corp_path(), &serde_json::to_vec(&old)?)?;
        let initial = c.initialize_corp_document()?;
        assert_eq!(
            serde_json::from_str::<Value>(initial["text"].as_str().unwrap())?,
            old
        );
        let personal = c.profile_text()?;
        assert!(
            serde_json::from_str::<Value>(&personal)?
                .get("internal_rules")
                .is_none()
        );
        assert!(c.profile()?.routes.personal == original.routes.personal);
        let next = serde_json::json!({"domain_suffix":["other.test"],"ip_cidr":[]});
        let edit = |base: &Value, data: &Value| {
            serde_json::from_value(serde_json::json!({"base":base,"text":data.to_string()}))
        };
        let (candidate, text, update) = c.prepare_corp_edit(edit(&initial["base"], &next)?)?;
        assert!(!update);
        // 模拟启动返回错误，覆盖已有两个文件的真实落盘和恢复路径。
        let mut different = candidate.clone();
        different.mixed_port += 1;
        assert!(
            c.with_saved_corp_rules(
                &c.stored_files()?,
                &text,
                Some(&different),
                || -> Result<()> { bail!("取消应用") }
            )
            .is_err()
        );
        assert_eq!(c.profile_text()?, personal);
        assert_eq!(c.corp_document()?, initial);
        c.with_saved_corp_rules(&c.stored_files()?, &text, None, || Ok(()))?;
        let snap = c.snapshot(c.profile()?)?;
        let rendered = snap.render_in(dir.path())?;
        let routes = rendered["route"]["rules"].as_array().unwrap();
        let index = |domain: &str, key: &str, value: &str| {
            routes
                .iter()
                .position(|r| r["domain_suffix"] == serde_json::json!([domain]) && r[key] == value)
                .unwrap()
        };
        assert!(
            index("manual.test", "outbound", "corplink")
                < index("other.test", "outbound", "corplink")
        );
        index("other.test", "action", "reject");
        assert_eq!(c.profile_text()?, personal);
        assert!(c.prepare_corp_edit(edit(&initial["base"], &old)?).is_err());
        let fresh = c.corp_document()?;
        assert!(
            c.prepare_corp_edit(edit(
                &fresh["base"],
                &serde_json::json!({"domain_suffix":[],"ip_cidr":["bad"]})
            )?)
            .is_err()
        );
        assert_eq!(fresh, c.corp_document()?);
        let status = c.desktop_profile()?;
        let result = c.desktop_action(
            "lookup-rule",
            serde_json::json!({"host":"other.test","network":"tcp"}),
        )?;
        assert_eq!(status["rule_revision"], result["revision"]);
        assert!(result["first"].is_number());
        // 从独立清单复制出的个人规则在清空公司清单后仍然生效。
        let mut with_copy = c.profile()?;
        with_copy.copy_corp_rule("domain_suffix", "other.test".into())?;
        c.with_saved_profile(&c.stored_files()?, Some(&with_copy), || Ok(()))?;
        let empty = serde_json::json!({"domain_suffix":[],"ip_cidr":[]});
        let (cleared, text, _) = c.prepare_corp_edit(edit(&fresh["base"], &empty)?)?;
        c.with_saved_corp_rules(&c.stored_files()?, &text, None, || Ok(()))?;
        assert!(cleared.routes.internal.is_empty());
        assert!(
            c.profile()?
                .routes
                .personal
                .iter()
                .any(|r| r.outbound == "corplink" && r.domain_suffix == ["other.test"])
        );
        private_write(&c.corp_path(), b"{")?;
        let broken = c.initialize_corp_document()?;
        assert!(broken["issue"].is_string());
        c.prepare_corp_edit(edit(&broken["base"], &next)?)?;
        Ok(())
    }
}
