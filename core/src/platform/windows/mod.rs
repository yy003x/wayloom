use crate::{Profile, Snapshot, config, imports};
use anyhow::{Context, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub struct Controller {
    pub profile_path: PathBuf,
}

pub fn private_write(path: &Path, data: &[u8]) -> Result<()> {
    // 文件继承当前用户 个人目录的 ACL，同目录替换避免留下半写配置。
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("缺少数据目录")?)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

impl Controller {
    pub fn open() -> Result<Self> {
        let dir = crate::layout::open(&crate::layout::home()?)?.join("config");
        fs::create_dir_all(&dir)?;
        let path = dir.join("profile.json");
        if !path.try_exists()? {
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(config::DEFAULT_PROFILE.as_bytes())?;
            match file.persist_noclobber(&path) {
                Ok(_) => {}
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Self { profile_path: path })
    }

    pub(crate) fn platform_call(&self, command: &str, input: &[u8]) -> Result<String> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let adapter = std::env::current_exe()?.with_file_name("Wayloom.Platform.exe");
        let mut child = Command::new(adapter)
            .args(["--desktop-call", command])
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let written = child
            .stdin
            .take()
            .context("缺少适配器输入")?
            .write_all(input);
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(crate::desktop::Failure::from_stderr(&output.stderr));
        }
        written?;
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    pub(crate) fn check_import_profile(&self, profile: &Profile) -> Result<()> {
        self.platform_call("check-profile", &serde_json::to_vec(profile)?)?;
        Ok(())
    }

    pub(crate) fn import_live_selection(&self) -> Result<String> {
        let state: serde_json::Value =
            serde_json::from_str(&self.platform_call("selection", &[])?)?;
        crate::imports::live_selected_label(&self.profile()?, &state)
    }

    pub fn apply_import(&self, request: imports::ImportRequest) -> Result<String> {
        self.platform_call("apply-import", &serde_json::to_vec(&request)?)
    }

    pub(crate) fn personal_text(&self) -> Result<String> {
        Ok(fs::read_to_string(&self.profile_path)?
            .trim_start_matches('\u{feff}')
            .to_owned())
    }
    pub fn profile_location(&self) -> &Path {
        &self.profile_path
    }
    pub fn status(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_str(&self.platform_call("status", &[])?)?)
    }
    pub fn connections(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_str(
            &self.platform_call("connections", &[])?,
        )?)
    }
    pub(crate) fn read_corp_rules(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_str(
            &self.platform_call("corp-rules-read", &[])?,
        )?)
    }

    pub(crate) fn submit_corp_rules(&self, request: &impl serde::Serialize) -> Result<String> {
        self.platform_call("corp-rules-save", &serde_json::to_vec(request)?)
    }

    pub fn panel_update(&self, input: &str) -> Result<String> {
        use crate::edit::PanelEdit;
        match serde_json::from_str::<PanelEdit>(input)? {
            PanelEdit::ImportCorpRules { rules, .. } => {
                let change = serde_json::json!({"base":self.corp_document()?["base"], "text":serde_json::to_string(&rules)?});
                self.submit_corp_rules(&change)
            }
            PanelEdit::SaveCorpRules(change) => self.submit_corp_rules(&change),
            PanelEdit::Dns(_)
            | PanelEdit::ImportSystemRules(_)
            | PanelEdit::SaveSystemRules { .. }
            | PanelEdit::ConfirmServiceMigration { .. } => {
                self.platform_call("apply-routing-edit", input.as_bytes())
            }
            PanelEdit::Changes {
                tun: None,
                system_proxy: None,
                mode,
                selected,
                service_selections,
                group_selections,
                ..
            } if mode.is_some()
                || selected.is_some()
                || !service_selections.is_empty()
                || !group_selections.is_empty() =>
            {
                self.platform_call("apply-routing-edit", input.as_bytes())
            }
            _ => self.platform_call("edit", input.as_bytes()),
        }
    }
    pub fn update_password(&self, tag: &str, account: &str, value: Option<&str>) -> Result<()> {
        self.platform_call(
            "credential",
            &serde_json::to_vec(
                &serde_json::json!({"tag":tag,"account":account,"password":value}),
            )?,
        )?;
        Ok(())
    }
    pub fn logs(&self) -> Result<String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = match fs::File::open(
            crate::layout::home()?.join(".wayloom/cache/sing-box/sing-box.log"),
        ) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok("暂无服务日志".into()),
            Err(e) => return Err(e.into()),
        };
        f.seek(SeekFrom::Start(f.metadata()?.len().saturating_sub(32768)))?;
        let mut data = Vec::new();
        f.read_to_end(&mut data)?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    }
    pub fn profile(&self) -> Result<Profile> {
        Ok(serde_json::from_str(&self.profile_text()?)?)
    }
    pub(crate) fn unresolved_snapshot(&self, profile: Profile) -> Result<Snapshot> {
        Ok(Snapshot {
            profile,
            secret: String::new(),
            passwords: Default::default(),
            password_revisions: Default::default(),
        })
    }
    pub(crate) fn windows_probe_config(&self, snapshot: &Snapshot) -> Result<serde_json::Value> {
        let loopback = if snapshot
            .profile
            .nodes
            .iter()
            .any(config::Node::uses_loopback)
        {
            self.platform_call("loopback", &[])?
        } else {
            String::new()
        };
        snapshot.render_probe(&loopback)
    }
    pub fn write_edit_candidate(&self, op: &str, input: &str, target: &Path) -> Result<()> {
        let current = self.profile_text()?;
        let p = if op == "credential" {
            let value: crate::desktop::Credential = serde_json::from_str(input)?;
            let mut p = serde_json::from_str(&current)?;
            crate::edit::change_password(
                &mut p,
                &value.tag,
                &value.account,
                value.password.as_deref(),
            )?;
            p
        } else if op == "restore-import" {
            let request: serde_json::Value = serde_json::from_str(input)?;
            anyhow::ensure!(request["base"] == crate::profile_revision(&current),
                "本地配置已变化，请重新预览");
            crate::edit::PanelEdit::Replace {
                base: current,
                text: request["text"].as_str().context("缺少配置草稿")?.to_owned(),
            }.merge_document(self, true)?
        } else {
            serde_json::from_str::<crate::edit::PanelEdit>(input)?.merge_personal(self)?
        };
        private_write(target, &serde_json::to_vec_pretty(&p)?)
    }
    pub fn import_to(&self, request: &imports::ImportRequest, target: &Path) -> Result<()> {
        let candidate = self.imported_profile(request)?;
        private_write(target, &serde_json::to_vec_pretty(&candidate)?)
    }

    pub fn prepare_corp_files(&self, input: &str, dir: &Path) -> Result<()> {
        let (profile, text, update_profile) =
            self.prepare_corp_edit(serde_json::from_str(input)?)?;
        let personal = if update_profile {
            Self::separate_profile_bytes(&profile)?
        } else {
            self.profile_text()?.into_bytes()
        };
        private_write(&dir.join("profile.json"), &personal)?;
        private_write(&dir.join("corplink-rules.json"), text.as_bytes())
    }

    pub fn render_to(
        &self,
        target: &Path,
        secret: String,
        ipv6: bool,
        loopback: &str,
        rules_path: &Path,
        import_check: bool,
    ) -> Result<Profile> {
        let mut profile = self.profile()?;
        Self::overlay_corp(&mut profile, rules_path)?;
        // 用户代理设置由桌面进程单独保存和释放。内核只负责转发。
        let system_proxy = std::mem::take(&mut profile.system_proxy);
        let deferred = import_check && profile.pending_service_migration();
        if deferred {
            profile.service_rules = Some(Vec::new());
        }
        let snapshot = Snapshot {
            profile,
            secret,
            passwords: Default::default(),
            password_revisions: Default::default(),
        };
        let root = target.parent().context("缺少运行目录")?;
        let mut cfg = snapshot.render_config(ipv6, Some(root), loopback)?;
        if snapshot.profile.tun {
            cfg["inbounds"][1]["interface_name"] = "Wayloom".into();
        }
        private_write(target, &serde_json::to_vec(&cfg)?)?;
        let mut active = snapshot.profile;
        if deferred {
            active.service_rules = None;
        }
        active.system_proxy = system_proxy;
        Ok(active)
    }
}
