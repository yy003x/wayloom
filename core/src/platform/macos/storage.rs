use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) fn private_temp(path: &Path, data: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("缺少父目录")?)?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    Ok(f)
}

pub fn private_write(path: &Path, data: &[u8]) -> Result<()> {
    private_temp(path, data)?.persist(path)?;
    Ok(())
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn publish(path: &Path, staged: Option<tempfile::NamedTempFile>) -> Result<()> {
    match staged {
        Some(file) => {
            file.persist(path)?;
            Ok(())
        }
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        },
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Record {
    Applied,
    Enabled,
    StopNetwork,
}

#[derive(Debug)]
pub(super) struct Accepted;

impl std::fmt::Display for Accepted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("服务已验收，生效记录发布未完成")
    }
}

impl Record {
    fn path(self, ctl: &crate::Controller) -> PathBuf {
        ctl.path(match self {
            Self::Applied => "applied.json",
            Self::Enabled => "enabled",
            Self::StopNetwork => "stop-network.json",
        })
    }
}

impl crate::Controller {
    fn accepted_records(&self) -> PathBuf {
        self.state_dir.join("accepted-records.json")
    }

    // 仅在持锁且服务已验收时发布这个文件。逐项发布被中断时，下次打开或变更会接着完成。
    pub(super) fn recover_records(&self) -> Result<()> {
        let previous = self.dir.join("stop-network.json");
        let current = self.path("stop-network.json");
        if previous != current && let Some(bytes) = read_optional(&previous)?
            && self.dir.canonicalize()? != self.state_dir.canonicalize()? {
            if let Some(existing) = read_optional(&current)? {
                anyhow::ensure!(existing == bytes ||
                    serde_json::from_slice::<serde_json::Value>(&existing)? == serde_json::from_slice::<serde_json::Value>(&bytes)?,
                    "两份停服清理记录冲突，请核对 {} 和 {}", previous.display(), current.display());
            } else {
                private_write(&current, &bytes)?;
            }
            fs::remove_file(previous)?;
        }
        let journal = self.accepted_records();
        if let Some(bytes) = read_optional(&journal)? {
            let records: Vec<(Record, Option<String>)> = serde_json::from_slice(&bytes)?;
            for (record, content) in records {
                let path = record.path(self);
                let bytes = content.as_deref().map(str::as_bytes);
                if read_optional(&path)?.as_deref() != bytes {
                    publish(&path, bytes.map(|b| private_temp(&path, b)).transpose()?)?;
                }
            }
            fs::remove_file(journal)?;
        }
        Ok(())
    }

    pub(super) fn with_records<T>(
        &self,
        records: &[(Record, Option<&[u8]>)],
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let mut staged = Vec::new();
        let mut contents = Vec::new();
        for &(record, bytes) in records {
            let path = record.path(self);
            // 现有目标必须可读，候选文件在同一目录提前分配；验收前旧记录仍可见。
            let previous =
                read_optional(&path).with_context(|| format!("读取 {} 失败", path.display()))?;
            if bytes.is_some() && previous.as_deref() == bytes {
                continue;
            }
            let candidate = bytes.map(|b| private_temp(&path, b)).transpose()?;
            staged.push((path, candidate));
            contents.push((record, bytes.map(std::str::from_utf8).transpose()?));
        }
        if staged.is_empty() {
            return work();
        }
        let journal = self.accepted_records();
        let acceptance = private_temp(&journal, &serde_json::to_vec(&contents)?)?;
        let value = work()?;
        acceptance.persist(&journal).context(Accepted)?;
        for (path, candidate) in staged {
            publish(&path, candidate)
                .with_context(|| format!("待更新 {}", path.display()))
                .context(Accepted)?;
        }
        fs::remove_file(journal).context(Accepted)?;
        Ok(value)
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    if fs::metadata(path)?.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn open(home: &Path) -> Result<crate::Controller> {
    let mut ctl = prepare(home)?;
    let _lock = ctl.lock()?;
    initialize_locked(&mut ctl)?;
    Ok(ctl)
}

pub(super) fn prepare(home: &Path) -> Result<crate::Controller> {
    let root = crate::layout::open(home)?;
    let config = root.join("config");
    let ctl = crate::Controller {
        dir: crate::layout::kernel_dir(&root)?,
        state_dir: root.join("run/service"),
        profile_path: config.join("profile.json"),
        profile_issue: None,
        on_tun_released: None,
    };
    for path in [&config, &ctl.dir, &ctl.state_dir] {
        private_dir(path)?;
    }
    crate::desktop::operation_phase("正在读取配置，等待配置锁")?;
    Ok(ctl)
}

pub(super) fn initialize_locked(ctl: &mut crate::Controller) -> Result<()> {
    if !ctl.path("token").try_exists()? {
        let token = super::macos::output(&mut std::process::Command::new("/usr/bin/uuidgen"))?;
        private_write(&ctl.path("token"), token.as_bytes())?;
    }
    // 状态与停服使用生效记录。个人配置不可写时仍能释放代理。
    ctl.profile_issue = ctl.initialize_system_files().err().map(|e| format!("{e:#}"));
    // 企业选择也可由原生面板修改。先恢复归属，再让首页读取配置；单项故障不能阻止停服。
    if let Err(e) = ctl.sync_company_probe() {
        eprintln!("企业探测地址同步失败：{e:#}");
    }
    Ok(())
}
