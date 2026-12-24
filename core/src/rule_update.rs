use crate::{
    Profile,
    config::Rule,
    rule_data::{self, Pack},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Previous {
    id: Option<String>,
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Update {
    pub base: String,
    pub bundle: Option<String>,
    #[serde(default)]
    pub rollback: bool,
    #[serde(default)]
    pub automatic: bool,
}

fn version(s: &str) -> Result<Vec<u32>> {
    let parts = s
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(parts.len() == 4, "规则版本格式不正确");
    Ok(parts)
}

impl Update {
    pub fn apply(self, mut profile: Profile) -> Result<Profile> {
        let previous = Previous {
            id: profile.rule_pack.as_ref().map(|p| p.id.clone()),
            rules: profile.service_rules.clone().unwrap_or_default(),
        };
        let (mut next, rules) = match (self.bundle, self.rollback) {
            (Some(text), false) => {
                let pack = Pack::verify(&text)?;
                let new_version = version(&pack.selection.version)?;
                if let Some(current) = &profile.rule_pack {
                    ensure!(
                        new_version >= version(&current.version)?,
                        "请选择回退上一版，不能直接降级"
                    );
                    ensure!(
                        new_version > version(&current.version)? || current.id == pack.selection.id,
                        "同一版本的规则内容发生变化"
                    );
                    if self.automatic {
                        let active = profile.rule_data()?.context("当前规则包缺失")?;
                        ensure!(
                            active.rules == previous.rules,
                            "本地系统分类已编辑，请手动确认更新"
                        );
                        ensure!(current.id != pack.selection.id, "规则已是最新版本");
                    }
                } else {
                    ensure!(!self.automatic, "请先手动导入规则包");
                }
                ensure!(
                    !self.automatic || profile.service_groups.is_some(),
                    "系统服务未启用，已跳过自动更新"
                );
                rule_data::store(text.as_bytes())?;
                (Some(pack.selection), pack.rules)
            }
            (None, true) if !self.automatic => {
                let saved = profile
                    .rule_pack
                    .as_ref()
                    .and_then(|p| p.previous.as_deref())
                    .context("没有可回退的规则版本")?;
                let prior: Previous = serde_json::from_str(&rule_data::stored(saved)?)?;
                let selection = prior
                    .id
                    .map(|id| {
                        Ok::<_, anyhow::Error>(Pack::verify(&rule_data::stored(&id)?)?.selection)
                    })
                    .transpose()?;
                (selection, prior.rules)
            }
            _ => anyhow::bail!("请选择完整规则包或回退操作"),
        };
        if let Some(ref mut pack) = next {
            // 无法解析的旧分类只能由本次事务原文恢复，不能将其作为空分类覆盖可用回退点。
            if profile.service_rules.is_none()
                || (previous.id.as_ref() == Some(&pack.id) && previous.rules == rules)
            {
                pack.previous = profile.rule_pack.as_ref().and_then(|p| p.previous.clone());
            } else if !previous.rules.is_empty() || previous.id.is_some() {
                pack.previous = Some(rule_data::store(&serde_json::to_vec(&previous)?)?);
            }
        }
        profile.install_rule_pack(next, rules);
        Ok(profile)
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::{Controller, edit::PanelEdit};
    use serde_json::{Value, json};
    use std::{fs, path::PathBuf, process::Command};

    #[test]
    fn rejects_modified_release() -> Result<()> {
        let mut bundle: Value = serde_json::from_str(&rule_data::test_pack())?;
        let mut bad_signature = bundle.clone();
        bad_signature["signature"] = json!("");
        assert!(Pack::verify(&bad_signature.to_string()).is_err());
        bundle["files"]["system-rules.json"] = json!("W10=");
        assert!(Pack::verify(&bundle.to_string()).is_err());
        Ok(())
    }

    // 只走文件事务，不接触 launchd、代理控制端口或正在运行的应用。
    #[test]
    fn installs_and_restores_catalog_in_isolation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        if std::env::var_os("WAYLOOM_TEST_RULE_CHILD").is_none() {
            let status = Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "rule_update::tests::installs_and_restores_catalog_in_isolation",
                ])
                .env("HOME", temp.path())
                .env("WAYLOOM_TEST_RULE_CHILD", temp.path())
                .status()?;
            ensure!(status.success(), "隔离规则迁移测试失败");
            return Ok(());
        }
        ensure!(
            Some(crate::layout::home()?.into_os_string())
                == std::env::var_os("WAYLOOM_TEST_RULE_CHILD")
        );
        let ctl = Controller::in_directory(temp.path());
        let token = Command::new("/usr/bin/uuidgen").output()?;
        ensure!(token.status.success(), "无法生成临时内核令牌");
        crate::private_write(
            &ctl.path("token"),
            String::from_utf8(token.stdout)?.trim().as_bytes(),
        )?;
        if let Some(source) = std::env::var_os("WAYLOOM_MIGRATION_INPUT") {
            for name in ["profile.json", "system-rules.json", "corplink-rules.json"] {
                fs::copy(PathBuf::from(&source).join(name), temp.path().join(name))?;
            }
        } else {
            ctl.initialize_system_files()?;
            fs::write(ctl.system_path(), r#"[{"outbound":"其他默认"}]"#)?;
        }
        ctl.initialize_system_files()?;
        let before = ctl.stored_files()?.profile()?;
        let corp = fs::read(ctl.corp_path()).ok();
        let install = |base: Value, rollback: bool, automatic: bool| -> Result<()> {
            let files = ctl.stored_files()?;
            let edit: PanelEdit = serde_json::from_value(json!({"update_rules":{
                "base":base,"bundle":(!rollback).then(rule_data::test_pack), "automatic":automatic,"rollback":rollback
            }}))?;
            let candidate = edit.merge_files(&ctl, &files, false)?;
            let after = ctl.files_for(&candidate, &files)?;
            ctl.replace_files(&files, &after)
        };
        let base = ctl.system_document()?["base"].clone();
        assert!(install(base.clone(), false, true).is_err());
        install(base.clone(), false, false)?;
        assert!(install(base, false, false).is_err());
        // 用实际内核 check 验证磁盘上的新规则，不启动监听或代理。
        ctl.check()?;
        let installed = ctl.stored_files()?.profile()?;
        let pack = installed.rule_data()?.context("缺少已安装规则")?;
        assert!(installed.service_rules.as_ref() == Some(&pack.rules));
        assert!(installed.rule_pack.as_ref().unwrap().transport.is_none());
        let old = serde_json::to_value(&before)?;
        let now = serde_json::to_value(&installed)?;
        for key in [
            "nodes",
            "groups",
            "selected",
            "final",
            "service_groups",
            "rules",
        ] {
            assert!(old[key] == now[key], "迁移改变了个人配置 {key}");
        }
        assert!(ctl.desktop_profile()?["rule_pack_rollback"] == true);
        let editor = ctl.desktop_action("editor-profile", Value::Null)?;
        let mut draft: Value = serde_json::from_str(editor["text"].as_str().unwrap())?;
        draft.as_object_mut().unwrap().remove("rule_pack");
        draft["lan_probe_domains"] = json!(["printer.test"]);
        let edit = PanelEdit::Replace {
            base: editor["base"].as_str().unwrap().into(),
            text: draft.to_string(),
        };
        let files = ctl.stored_files()?;
        let candidate = edit.merge_files(&ctl, &files, false)?;
        ctl.replace_files(&files, &ctl.files_for(&candidate, &files)?)?;
        let saved = ctl.stored_files()?.profile()?;
        assert!(saved.rule_pack == installed.rule_pack);
        assert_eq!(saved.lan_probe_domains, ["printer.test"]);
        assert!(install(ctl.system_document()?["base"].clone(), false, true).is_err());
        fs::write(ctl.system_path(), "[broken")?;
        let damaged = ctl.system_document()?["base"].clone();
        assert!(install(damaged.clone(), false, true).is_err());
        fs::write(ctl.system_path(), "[broken\n")?;
        assert!(install(damaged, false, false).is_err());
        install(ctl.system_document()?["base"].clone(), false, false)?;
        let repaired = ctl.stored_files()?.profile()?;
        assert!(repaired.service_rules == installed.service_rules);
        assert!(repaired.rule_pack == installed.rule_pack);
        fs::write(ctl.system_path(), r#"[{"outbound":"Other"}]"#)?;
        let base = ctl.system_document()?["base"].clone();
        let error = install(base.clone(), false, true).unwrap_err();
        assert!(error.to_string().contains("本地系统分类已编辑"));
        install(base, true, false)?;
        let restored = ctl.stored_files()?.profile()?;
        assert!(restored.rule_pack.is_none());
        assert!(restored.service_rules == before.service_rules);
        assert!(restored.service_groups == before.service_groups);
        assert!(fs::read(ctl.corp_path()).ok() == corp);

        // 首次从空配置安装，不应生成指向空清单的回退入口。
        let fresh = tempfile::tempdir()?;
        let first = Controller::in_directory(fresh.path());
        first.initialize_system_files()?;
        let base = first.system_document()?["base"].clone();
        let update = serde_json::from_value(json!({"base":base, "bundle":rule_data::test_pack()}))?;
        let profile = first.stored_files()?.update_rules(update)?;
        profile.validate()?;
        assert!(profile.rule_pack.as_ref().unwrap().previous.is_none());
        assert_eq!(
            profile.service_groups.as_ref().unwrap()["Mainland"],
            "direct"
        );
        Ok(())
    }
}
