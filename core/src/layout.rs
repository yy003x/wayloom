use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub fn home() -> Result<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let path = PathBuf::from(env::var_os(name).with_context(|| format!("缺少 {name}"))?);
    ensure!(path.is_absolute(), "{name} 必须是绝对路径");
    Ok(path)
}

fn directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    #[cfg(windows)]
    fs::create_dir_all(path)?;
    Ok(())
}

pub(crate) fn temp_dir() -> Result<PathBuf> {
    let path = home()?.join(".wayloom/tmp");
    directory(&path)?;
    Ok(path)
}

pub(crate) fn tempfile() -> Result<fs::File> {
    Ok(tempfile::tempfile_in(temp_dir()?)?)
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        directory(dst)?;
        for child in fs::read_dir(src)? {
            let child = child?;
            copy_tree(&child.path(), &dst.join(child.file_name()))?;
        }
    } else if meta.is_file() {
        fs::copy(src, dst)?;
    } else {
        anyhow::bail!("请先检查旧数据中的链接或正在使用的文件：{}", src.display());
    }
    Ok(())
}

// 旧版仍可从原位置回退。目标中已有的独立副本先归档，整项复制完成后再发布。
fn import(src: &Path, dst: &Path, root: &Path) -> Result<()> {
    let relative = dst.strip_prefix(root)?;
    let entry = root.join(".storage-v2-progress").join(relative);
    let copy = entry.join("incoming");
    if entry.try_exists()? {
        // 发布通过 rename 取走 incoming，因此即使进程刚发布就退出，也能识别已完成项。
        if !copy.try_exists()? {
            return Ok(());
        }
    } else {
        if !src.try_exists()? || (dst.try_exists()? && src.canonicalize()? == dst.canonicalize()?) {
            return Ok(());
        }
        let progress = entry.parent().context("缺少迁移记录目录")?;
        directory(progress)?;
        let stage = tempfile::tempdir_in(progress)?;
        copy_tree(src, &stage.path().join("incoming"))
            .with_context(|| format!("迁移 {}", src.display()))?;
        fs::rename(stage.path(), &entry)?;
    }
    let parent = dst.parent().context("缺少目标目录")?;
    directory(parent)?;
    if fs::symlink_metadata(dst).is_ok() {
        let backups = root.join("backups/storage");
        directory(&backups)?;
        let archive = tempfile::Builder::new()
            .prefix("previous-")
            .tempdir_in(backups)?;
        let saved = archive.path().join(relative);
        directory(saved.parent().context("缺少备份目录")?)?;
        fs::rename(dst, &saved)?;
        let archive = archive.keep();
        if let Err(err) = fs::rename(&copy, dst) {
            fs::rename(&saved, dst)?;
            fs::remove_dir_all(archive)?;
            return Err(err.into());
        }
    } else {
        fs::rename(copy, dst)?;
    }
    Ok(())
}

#[cfg(unix)]
fn migrate(home: &Path, root: &Path) -> Result<()> {
    for (old, new) in [
        (".config/wayloom/profile.json", "config/profile.json"),
        (
            ".config/wayloom/preferences.json",
            "config/preferences.json",
        ),
        (".config/wayloom/service", "config/service"),
        (".config/wayloom/corplink", "corplink/data"),
        (".config/wayloom/corplink-state", "corplink/state"),
        (".cache/wayloom/corplink", "corplink/cache"),
        (".cache/wayloom/panel-state.json", "cache/panel-state.json"),
        (".cache/wayloom/sing-box", "cache/sing-box"),
    ] {
        import(&home.join(old), &root.join(new), root)?;
    }
    Ok(())
}

#[cfg(windows)]
fn migrate(_: &Path, root: &Path) -> Result<()> {
    let old =
        PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?).join("Wayloom");
    for (name, folder) in [
        ("profile.json", "config"),
        ("preferences.json", "config"),
        ("panel-state.json", "cache"),
        ("runtime.json", "config/service"),
        ("system-proxy.json", "config/service"),
        ("rules", "config/service"),
        ("sing-box.log", "cache/sing-box"),
        ("cache.db", "cache/sing-box"),
    ] {
        import(&old.join(name), &root.join(folder).join(name), root)?;
    }
    let corp = old.join("corplink");
    if corp.try_exists()? {
        import(
            &corp.join("company.txt"),
            &root.join("corplink/state/company.txt"),
            root,
        )?;
        for child in fs::read_dir(corp)? {
            let child = child?;
            let name = child.file_name();
            let hash = name.to_string_lossy();
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            for file in fs::read_dir(child.path())? {
                let file = file?;
                let group = match file.file_name().to_str() {
                    Some("portable.ext4") => "docker/qemu",
                    Some("vm.log") => "corplink/cache",
                    Some("login.dpapi") => "corplink/state/companies",
                    Some("bootstrap.tar") => continue,
                    _ => "corplink/data",
                };
                import(
                    &file.path(),
                    &root.join(group).join(&name).join(file.file_name()),
                    root,
                )?;
            }
        }
    }
    Ok(())
}

pub fn open(home: &Path) -> Result<PathBuf> {
    let root = home.join(".wayloom");
    let marker = root.join(".storage-v2");
    if !marker.try_exists()? {
        directory(&root)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("storage.lock"))?;
        lock.lock()?;
        if !marker.try_exists()? {
            migrate(home, &root)?;
            fs::File::create(marker)?;
            let progress = root.join(".storage-v2-progress");
            if progress.try_exists()? {
                fs::remove_dir_all(progress)?;
            }
        }
    }
    for name in [
        "config/service",
        "cache/sing-box",
        "corplink/data",
        "corplink/state",
        "corplink/cache",
        "docker",
        "tmp",
    ] {
        directory(&root.join(name))?;
    }
    Ok(root)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn failed_import_resumes_after_published_entries() -> Result<()> {
        let home = tempfile::tempdir()?;
        let old = home.path().join(".config/wayloom");
        let root = home.path().join(".wayloom");
        directory(&old.join("service"))?;
        directory(&root.join("config"))?;
        fs::write(old.join("profile.json"), "legacy")?;
        let profile = root.join("config/profile.json");
        fs::write(&profile, "existing")?;
        let link = old.join("service/link");
        symlink("missing", &link)?;

        assert!(open(home.path()).is_err());
        assert_eq!(fs::read_to_string(&profile)?, "legacy");
        fs::write(&profile, "edited after import")?;
        assert!(open(home.path()).is_err());
        fs::remove_file(link)?;
        open(home.path())?;

        assert_eq!(fs::read_to_string(profile)?, "edited after import");
        let backups =
            fs::read_dir(root.join("backups/storage"))?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(backups.len(), 1);
        assert_eq!(
            fs::read_to_string(backups[0].path().join("config/profile.json"))?,
            "existing"
        );
        assert!(root.join(".storage-v2").is_file());
        Ok(())
    }
}
