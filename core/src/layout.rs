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

fn directory(path: &Path) -> std::io::Result<()> {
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

pub(crate) fn work_dir(home: &Path) -> Result<PathBuf> {
    let dir = home.join(".wayloom/run/work");
    directory(&dir)?;
    Ok(dir)
}

pub(crate) fn tempfile() -> Result<fs::File> {
    let home = home()?;
    #[cfg(unix)]
    {
        cache_tempfile(&home)
    }
    // Windows 的临时文件在句柄关闭前会阻止删除其父目录。
    #[cfg(windows)]
    {
        Ok(tempfile::tempfile_in(work_dir(&home)?)?)
    }
}

#[cfg(unix)]
fn cache_tempfile(home: &Path) -> Result<fs::File> {
    let dir = home.join(".wayloom/cache/tmp");
    // 打开后立即解除目录项；清理若恰好发生在创建期间，改在运行目录分配句柄。
    match directory(&dir).and_then(|()| tempfile::tempfile_in(&dir)) {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(tempfile::tempfile_in(work_dir(home)?)?)
        }
        Err(e) => Err(e.into()),
    }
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

// 临时副本与最终目标位于同一卷，只有整项复制成功后才发布。
fn publish_copy(src: &Path, dst: &Path) -> Result<()> {
    let stage = tempfile::tempdir_in(dst.parent().context("缺少迁移目标目录")?)?;
    let incoming = stage.path().join("incoming");
    copy_tree(src, &incoming)?;
    fs::rename(incoming, dst)?;
    Ok(())
}

#[cfg(any(windows, test))]
fn recover_proxy_record(root: &Path) -> Result<()> {
    let old = root.join("config/service/system-proxy.json");
    let new = root.join("run/service/system-proxy.json");
    if !old.try_exists()? {
        return Ok(());
    }
    if new.try_exists()? {
        if old.canonicalize()? == new.canonicalize()? {
            return Ok(());
        }
        let a = fs::read(&old)?;
        let b = fs::read(&new)?;
        ensure!(
            a == b
                || serde_json::from_slice::<serde_json::Value>(&a).is_ok_and(|v| {
                    serde_json::from_slice::<serde_json::Value>(&b).is_ok_and(|w| v == w)
                }),
            "系统代理恢复记录冲突，已保留 {} 和 {}",
            old.display(),
            new.display()
        );
    } else {
        match fs::rename(&old, &new) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => publish_copy(&old, &new)?,
            Err(e) => return Err(e.into()),
        }
    }
    // 必须移走旧记录，否则 Windows 恢复系统代理后下一次启动还会重复导入。
    fs::remove_file(old)?;
    Ok(())
}

pub(crate) fn kernel_dir(root: &Path) -> Result<PathBuf> {
    let dir = root.join("run/sing-box");
    #[cfg(target_os = "macos")]
    if !dir.try_exists()? && root.join("cache/sing-box").try_exists()? {
        return Ok(root.join("cache/sing-box"));
    }
    Ok(dir)
}

#[cfg(target_os = "macos")]
fn migrate_kernel_when_idle(root: &Path, src: &Path, dst: &Path) -> Result<()> {
    let service = root.join("run/service");
    directory(&service)?;
    let control = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(service.join("control.lock"))?;
    // 与新旧控制器共用配置锁。当前启动者也可能正在等待本进程就绪，不能阻塞取锁。
    match control.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    let result = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-t", "+D"])
        .arg(src.canonicalize()?)
        .output()?;
    if !result.stdout.is_empty() {
        return Ok(());
    }
    if result.status.code() != Some(1) || !result.stderr.is_empty() {
        eprintln!(
            "无法确认 {} 已停止使用，暂缓跨卷迁移：{}",
            src.display(),
            String::from_utf8_lossy(&result.stderr)
        );
        return Ok(());
    }
    publish_copy(src, dst)
}

// 先归档目标中已有的独立副本，整项复制完成后再替换目标，源目录可用于恢复。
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

#[cfg(target_os = "macos")]
fn adopt_directory(source: &Path, target: &Path) -> Result<()> {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };
    if target.is_symlink() {
        ensure!(
            fs::read_link(target)? == target,
            "运行目录被其他链接占用：{}",
            target.display()
        );
    } else {
        if target.try_exists()? {
            // 只允许替换空目录，两个独立会话的状态不能合并或覆盖。
            fs::remove_dir(target)
                .with_context(|| format!("运行目录已有独立状态，已保留 {}", target.display()))?;
        }
        symlink(target, target)?;
    }
    let src = CString::new(source.as_os_str().as_bytes())?;
    let dst = CString::new(target.as_os_str().as_bytes())?;
    // 交换后，原路径立即指向同一个目录及锁 inode。交换前中断时可从目标链接继续。
    if unsafe { libc::renamex_np(src.as_ptr(), dst.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error()).context("接续运行目录失败");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn adopt_service_dirs(root: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let state = root.join("config/service");
    let work = root.join("cache/sing-box");
    let current = root.join("run/service");
    let kernel = root.join("run/sing-box");
    let needs_state = || -> Result<bool> {
        Ok(!state.is_symlink()
            && state.try_exists()?
            && !(current.is_symlink() && fs::read_link(&current)? == state))
    };
    let needs_work = || -> Result<bool> { Ok(!work.is_symlink() && work.try_exists()?) };
    if !needs_state()? && !needs_work()? {
        return Ok(());
    }
    directory(&root.join("run"))?;
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("run/storage.lock"))?;
    lock.lock()?;
    let run_device = fs::metadata(root.join("run"))?.dev();
    if needs_state()? {
        if fs::metadata(&state)?.dev() == run_device {
            adopt_directory(&state, &current)?;
        } else {
            // 跨卷复制锁文件会创建第二把锁。新入口直接引用持有会话的目录。
            if current.try_exists()? {
                fs::remove_dir(&current)?;
            }
            std::os::unix::fs::symlink(&state, &current)?;
        }
    }
    if needs_work()? {
        if fs::metadata(&work)?.dev() == run_device {
            adopt_directory(&work, &kernel)?;
        } else {
            if kernel.is_dir() && kernel.read_dir()?.next().is_none() {
                fs::remove_dir(&kernel)?;
            }
            if !kernel.try_exists()? {
                migrate_kernel_when_idle(root, &work, &kernel)?;
            }
        }
    }
    Ok(())
}

pub fn open(home: &Path) -> Result<PathBuf> {
    let root = home.join(".wayloom");
    if !root.join("config/profile.json").try_exists()? {
        #[cfg(unix)]
        let previous = home.join(".config/wayloom");
        #[cfg(windows)]
        let previous = PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?).join("Wayloom");
        check_previous_data(&previous, &root)?;
    }
    #[cfg(target_os = "macos")]
    adopt_service_dirs(&root)?;
    let marker = root.join("config/.storage-v2");
    let old_marker = root.join(".storage-v2");
    let old_lock_path = root.join("storage.lock");
    let moves = [
        ("config/service", "run/service"),
        ("cache/sing-box", "run/sing-box"),
        ("cache/panel-state.json", "run/panel-state.json"),
        ("quit.log", "run/quit.log"),
        #[cfg(windows)]
        ("cache/webview", "run/webview"),
    ];
    let mut pending = !marker.try_exists()? || old_marker.try_exists()? || old_lock_path.try_exists()?;
    #[cfg(windows)]
    {
        pending |= root.join("config/service/system-proxy.json").try_exists()?;
    }
    for (old, new) in moves {
        pending |= !root.join(new).try_exists()? && root.join(old).try_exists()?;
    }
    #[cfg(unix)]
    let link = root.join("config/.service-link");
    #[cfg(unix)]
    {
        pending |= link.is_symlink();
    }
    if pending {
        directory(&root.join("run"))?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("run/storage.lock"))?;
        lock.lock()?;
        // 升级时先等旧版完成正在进行的迁移，再判断它是否已发布完成标记。
        let old_lock = if old_lock_path.try_exists()? {
            let file = fs::File::options().read(true).write(true).open(&old_lock_path)?;
            file.lock()?;
            Some(file)
        } else {
            None
        };
        #[cfg(unix)]
        if link.is_symlink() {
            ensure!(
                fs::read_link(&link)? == Path::new("../run/service"),
                "旧服务路径迁移记录无效"
            );
        }
        if !marker.try_exists()? {
            directory(&root.join("config"))?;
            if !old_marker.try_exists()? {
                migrate(home, &root)?;
            }
            fs::File::create_new(&marker)?;
            let progress = root.join(".storage-v2-progress");
            if progress.try_exists()? {
                fs::remove_dir_all(progress)?;
            }
        }
        // 在创建新工作目录前整项改名，保留数据库、服务记录以及运行中的 Unix 文件句柄。
        for (old, new) in moves {
            let (src, dst) = (root.join(old), root.join(new));
            if !dst.try_exists()? && src.try_exists()? {
                directory(dst.parent().context("缺少数据目录")?)?;
                // 已注册的 launchd 项和已渲染的规则引用仍可能按原路径重新打开文件。
                #[cfg(unix)]
                if old == "config/service" && !link.is_symlink() {
                    std::os::unix::fs::symlink("../run/service", &link)?;
                }
                match fs::rename(&src, &dst) {
                    Ok(()) => (),
                    Err(e)
                        if e.kind() == std::io::ErrorKind::CrossesDevices
                            && old.starts_with("cache/") =>
                    {
                        // 跨卷无法保留文件句柄。旧内核运行时仍从原位置管理和停服，退出后再复制。
                        #[cfg(target_os = "macos")]
                        if old == "cache/sing-box" {
                            migrate_kernel_when_idle(&root, &src, &dst)?;
                            continue;
                        }
                        publish_copy(&src, &dst)
                            .with_context(|| format!("跨卷迁移 {}", src.display()))?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound && !src.try_exists()? => (),
                    Err(e) => return Err(e).with_context(|| format!("迁移 {}", src.display())),
                }
            }
            #[cfg(unix)]
            if old == "config/service" && link.is_symlink() {
                fs::rename(&link, &src)?;
            }
        }
        #[cfg(windows)]
        recover_proxy_record(&root)?;
        // 新标记已落盘。中途退出留下两份时，下次只清理旧文件。
        if old_marker.try_exists()? {
            fs::remove_file(&old_marker)?;
        }
        if old_lock.is_some() {
            fs::remove_file(&old_lock_path)?;
        }
    }
    directory(&kernel_dir(&root)?)?;
    for name in [
        "config",
        "run/service",
        "corplink/data",
        "corplink/state",
        "corplink/cache",
        "docker",
    ] {
        directory(&root.join(name))?;
    }
    Ok(root)
}

fn check_previous_data(previous: &Path, root: &Path) -> Result<()> {
    let config = root.join("config");
    if !previous.try_exists()? || (config.try_exists()? && previous.canonicalize()? == config.canonicalize()?) {
        return Ok(());
    }
    // 安装目录和空目录本身不代表有配置；只识别保存用户数据的条目。
    for name in ["profile.json", "preferences.json", "corplink", "corplink-state", "system-proxy.json", "service"] {
        let path = previous.join(name);
        if path.try_exists()? && (!path.is_dir() || fs::read_dir(&path)?.next().transpose()?.is_some()) {
            anyhow::bail!(
                "检测到已有 Wayloom 数据 {}。请先停止原实例，备份并归档 {} 中的用户数据，再启动 Wayloom。可在「导入」中恢复备份的 profile.json；独立规则文件放入 {}，飞连可在「飞连」中重新登录。",
                path.display(), previous.display(), config.display()
            );
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Seek, Write};
    use std::os::unix::fs::symlink;

    #[test]
    fn existing_user_data_is_reported_before_creating_a_default_profile() -> Result<()> {
        let home = tempfile::tempdir()?;
        let old = home.path().join(".config/wayloom/corplink");
        directory(&old)?;
        fs::write(old.join("config.json"), "{}")?;
        let error = open(home.path()).unwrap_err().to_string();
        assert!(error.contains(old.to_str().unwrap()) && error.contains("备份"));
        assert!(!home.path().join(".wayloom").exists());
        fs::rename(old, home.path().join("saved-company"))?;
        assert!(open(home.path())?.join("config").is_dir());
        Ok(())
    }


    #[cfg(target_os = "macos")]
    #[test]
    fn cross_volume_copy_waits_for_the_controller_and_the_old_kernel() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let src = root.join("cache/sing-box");
        let dst = root.join("run/sing-box");
        directory(&src)?;
        directory(&root.join("run/service"))?;
        let lock = fs::File::create(root.join("run/service/control.lock"))?;
        lock.lock()?;
        migrate_kernel_when_idle(root, &src, &dst)?;
        assert_eq!(kernel_dir(root)?, src);
        drop(lock);
        let mut db = fs::File::create(src.join("cache.db"))?;
        migrate_kernel_when_idle(root, &src, &dst)?;
        assert!(!dst.exists());
        db.write_all(b"last write")?;
        drop(db);
        migrate_kernel_when_idle(root, &src, &dst)?;
        assert_eq!(kernel_dir(root)?, dst);
        assert_eq!(fs::read(dst.join("cache.db"))?, b"last write");
        Ok(())
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn adopts_a_running_sessions_lock_token_and_enabled_record() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join(".wayloom");
        let state = root.join("config/service");
        let work = root.join("cache/sing-box");
        directory(&state)?;
        directory(&work)?;
        let held = fs::File::create(state.join("control.lock"))?;
        held.lock()?;
        fs::write(state.join("token"), "active-token")?;
        fs::write(state.join("applied.json"), "snapshot")?;
        fs::write(work.join("enabled"), "")?;
        open(home.path())?;
        let active = root.join("run/service");
        assert!(matches!(
            fs::File::open(active.join("control.lock"))?.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        assert_eq!(fs::read_to_string(active.join("token"))?, "active-token");
        assert_eq!(fs::read_to_string(state.join("applied.json"))?, "snapshot");
        assert!(kernel_dir(&root)?.join("enabled").is_file());
        open(home.path())?;
        Ok(())
    }

    #[test]
    fn proxy_record_from_rollback_is_consumed_once_and_conflicts_preserved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        directory(&root.join("config/service"))?;
        directory(&root.join("run/service"))?;
        let old = root.join("config/service/system-proxy.json");
        let new = root.join("run/service/system-proxy.json");
        fs::write(&old, r#"{"Server":"one"}"#)?;
        fs::write(&new, r#"{"Server":"two"}"#)?;
        assert!(recover_proxy_record(root).is_err());
        assert_eq!(fs::read_to_string(&old)?, r#"{"Server":"one"}"#);
        assert_eq!(fs::read_to_string(&new)?, r#"{"Server":"two"}"#);
        fs::remove_file(&new)?;
        recover_proxy_record(root)?;
        assert!(!old.exists());
        assert_eq!(fs::read_to_string(&new)?, r#"{"Server":"one"}"#);
        fs::write(&old, r#"{ "Server": "one" }"#)?;
        recover_proxy_record(root)?;
        assert!(!old.exists());
        fs::remove_file(&new)?;
        recover_proxy_record(root)?;
        assert!(!new.exists());
        Ok(())
    }

    #[test]
    fn deleting_cache_preserves_open_files_and_allows_new_operations() -> Result<()> {
        let home = tempfile::tempdir()?;
        let cache = home.path().join(".wayloom/cache");
        let scratch = cache.join("tmp");
        let mut file = cache_tempfile(home.path())?;
        file.write_all(b"before")?;
        fs::remove_dir_all(&cache)?;
        file.write_all(b" after")?;
        file.rewind()?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        assert_eq!(text, "before after");
        cache_tempfile(home.path())?.write_all(b"next operation")?;
        assert!(scratch.is_dir());
        Ok(())
    }

    #[test]
    fn interrupted_service_move_restores_the_old_launcher_path() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join(".wayloom");
        directory(&root.join("config"))?;
        directory(&root.join("run/service"))?;
        fs::write(root.join(".storage-v2"), [])?;
        fs::write(root.join("run/service/runtime.json"), "{}")?;
        symlink("../run/service", root.join("config/.service-link"))?;
        open(home.path())?;
        assert_eq!(fs::read(root.join("config/service/runtime.json"))?, b"{}");
        assert!(!root.join("config/.service-link").is_symlink());
        Ok(())
    }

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
        assert!(root.join("config/.storage-v2").is_file());
        assert!(root.join("run/storage.lock").is_file());
        assert!(!root.join(".storage-v2").exists());
        assert!(!root.join("storage.lock").exists());
        Ok(())
    }
}
