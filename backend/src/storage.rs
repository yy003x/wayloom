use anyhow::{Context, Result, ensure};
use std::{
    ffi::CString,
    fs::{self, File},
    io::ErrorKind,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
};

pub(crate) fn runtime_dir(home: &Path) -> PathBuf {
    home.join(".cache/wayloom/sing-box")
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

fn config_lock(home: &Path) -> Result<File> {
    let config = home.join(".config/wayloom");
    private_dir(&config)?;
    let lock = File::open(config)?;
    lock.lock()?;
    Ok(lock)
}

fn exchange(old: &Path, new: &Path) -> Result<()> {
    let from = CString::new(old.as_os_str().as_bytes())?;
    let to = CString::new(new.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("无法原子迁移 {} 到 {}", old.display(), new.display()));
    }
    Ok(())
}

// 调用者持有配置目录锁。交换目录和兼容链接，旧进程的锁、数据库和容器挂载仍指向原 inode。
fn adopt_directory(old: &Path, new: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(old) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if meta.is_symlink() {
        ensure!(
            fs::read_link(old)? == new,
            "请核对旧数据目录的符号链接 {}",
            old.display()
        );
        return Ok(true);
    }
    ensure!(meta.is_dir(), "旧数据路径并非目录：{}", old.display());
    match fs::symlink_metadata(new) {
        Ok(meta) if meta.is_symlink() && fs::read_link(new)? == old => return Ok(true),
        Ok(meta) if meta.is_symlink() && fs::read_link(new)? == new => {
            // 上一次在交换前退出，继续使用已准备好的链接。
        }
        Ok(meta) => {
            ensure!(
                meta.is_dir() && fs::read_dir(new)?.next().is_none(),
                "新旧数据目录均已存在，请核对后合并：{} 和 {}",
                new.display(),
                old.display()
            );
            fs::remove_dir(new)?;
            symlink(new, new)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => symlink(new, new)?,
        Err(e) => return Err(e.into()),
    }
    if let Err(e) = exchange(old, new) {
        if e.downcast_ref::<std::io::Error>()
            .and_then(|err| err.raw_os_error())
            == Some(libc::EXDEV)
        {
            // 跨卷不能交换 inode。用新路径访问原目录，仍与现有进程共用锁和挂载。
            let stage = tempfile::tempdir_in(new.parent().context("新数据路径缺少父目录")?)?;
            let alias = stage.path().join("data");
            symlink(old, &alias)?;
            fs::rename(alias, new)?;
            return Ok(true);
        }
        fs::remove_file(new).context("清理迁移链接失败")?;
        return Err(e);
    }
    Ok(true)
}

pub(crate) fn open(home: &Path) -> Result<crate::Controller> {
    let migration = config_lock(home)?;
    private_dir(&home.join(".cache/wayloom"))?;
    let dir = runtime_dir(home);
    adopt_directory(&home.join("Library/Application Support/local-proxy"), &dir)?;
    private_dir(&dir)?;
    // 后续读写由原服务锁串行，等待代理操作时应让面板继续读取个人偏好。
    drop(migration);
    let mut ctl = crate::Controller {
        dir,
        state_dir: home.join(".config/wayloom/service"),
        profile_path: home.join(".config/wayloom/profile.json"),
        profile_issue: None,
    };
    let _control = ctl.lock()?;
    if !ctl.state_dir.try_exists()? {
        // 完整发布启动和控制所需的同一代文件，缓存清空后仍能使用已验收的配置。
        let stage = tempfile::Builder::new()
            .prefix(".service-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(ctl.profile_path.parent().unwrap())?;
        for name in ["token", "applied.json", "runtime.json"] {
            let old = ctl.dir.join(name);
            if old.try_exists()? {
                crate::private_write(&stage.path().join(name), &fs::read(old)?)?;
            }
        }
        fs::rename(stage.path(), &ctl.state_dir)?;
    }
    if !ctl.path("token").try_exists()? {
        let token = crate::os::output(&mut std::process::Command::new("/usr/bin/uuidgen"))?;
        crate::private_write(&ctl.path("token"), token.as_bytes())?;
    }
    // 只有读取或修改个人配置才需要等待旧卷重新挂载，状态、停止和清理只依赖运行记录。
    ctl.profile_issue = prepare_profile(home, &ctl).err().map(|e| format!("{e:#}"));
    Ok(ctl)
}

fn prepare_profile(home: &Path, ctl: &crate::Controller) -> Result<()> {
    let pointer = ctl.path("profile-location.json");
    let migrated = ctl.state_dir.join("profile-migrated");
    if !ctl.profile_path.try_exists()? {
        let previous = if migrated.try_exists()? {
            None
        } else {
            match fs::read(&pointer) {
                Ok(bytes) => {
                    let path: PathBuf =
                        serde_json::from_slice(&bytes).context("旧版配置位置无效")?;
                    (path != ctl.profile_path).then_some(path)
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let default = home.join(".config/local-proxy/profile.json");
                    default.try_exists()?.then_some(default)
                }
                Err(e) => return Err(e.into()),
            }
        };
        if let Some(path) = previous {
            let contents =
                fs::read(&path).with_context(|| format!("无法迁移原配置 {}", path.display()))?;
            crate::private_write(&ctl.profile_path, &contents)?;
        } else {
            crate::private_write(&ctl.profile_path, crate::config::EXAMPLE.as_bytes())?;
        }
    }
    if !migrated.try_exists()? {
        crate::private_write(&migrated, b"1")?;
    }
    // Build 24 曾将旧客户端指向新版配置。解除该指针，旧版继续使用自己的配置和凭据格式。
    if pointer.try_exists()?
        && serde_json::from_slice::<PathBuf>(&fs::read(&pointer)?)
            .ok()
            .as_ref()
            == Some(&ctl.profile_path)
    {
        fs::remove_file(pointer)?;
    }
    Ok(())
}

pub fn migrate_corplink() -> Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").context("无法定位用户目录")?);
    let _migration = config_lock(&home)?;
    let config = home.join(".config/wayloom/corplink");
    if std::env::var_os("CORPLINK_DATA_DIR").is_none_or(|dir| Path::new(&dir) == config) {
        adopt_directory(&home.join(".local/share/local-proxy"), &config)?;
    }
    Ok(())
}
