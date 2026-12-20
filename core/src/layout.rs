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

#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
fn publish_copy(src: &Path, dst: &Path) -> Result<()> {
    let stage = tempfile::tempdir_in(dst.parent().context("缺少迁移目标目录")?)?;
    let incoming = stage.path().join("incoming");
    copy_tree(src, &incoming)?;
    fs::rename(incoming, dst)?;
    Ok(())
}

#[cfg(target_os = "macos")]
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
    let pending_link = root.join("config/.service-link");
    let needs_state = || -> Result<bool> {
        Ok(!state.is_symlink()
            && state.try_exists()?
            && !(current.is_symlink() && fs::read_link(&current)? == state))
    };
    let needs_work = || -> Result<bool> { Ok(!work.is_symlink() && work.try_exists()?) };
    if !pending_link.is_symlink() && !needs_state()? && !needs_work()? {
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
    if pending_link.is_symlink() {
        ensure!(fs::read_link(&pending_link)? == Path::new("../run/service"),
            "服务目录接续记录无效：{}", pending_link.display());
        if fs::symlink_metadata(&state).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            ensure!(current.is_dir() && !current.is_symlink(), "服务目录接续缺少目标：{}", current.display());
            fs::rename(&pending_link, &state)?;
        }
    }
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
    if pending_link.is_symlink() {
        // 中断也可能发生在移动前，或在链接已发布之后；只清理已接续同一目录的记录。
        ensure!(state.is_dir() && state.canonicalize()? == current.canonicalize()?,
            "服务目录接续冲突，请核对 {} 和 {}", state.display(), current.display());
        fs::remove_file(&pending_link)?;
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
    let progress = root.join(".storage-v2-progress");
    if progress.try_exists()? && !root.join(".storage-v2").try_exists()?
        && !root.join("config/.storage-v2").try_exists()? {
        anyhow::bail!(
            "用户数据迁移尚未完成（{}）。请使用发起迁移的版本完成操作，或备份并核对原目录、记录中的 incoming 与 {} 的数据，确认恢复后将记录目录移出。",
            progress.display(), root.display()
        );
    }
    if !root.join("config/profile.json").try_exists()? {
        #[cfg(unix)]
        let previous = home.join(".config/wayloom");
        #[cfg(windows)]
        let previous = PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?).join("Wayloom");
        check_previous_data(&previous, &root)?;
    }
    #[cfg(target_os = "macos")]
    {
        adopt_service_dirs(&root)?;
        directory(&kernel_dir(&root)?)?;
    }
    for name in [
        "config",
        "run/service",
        #[cfg(not(target_os = "macos"))]
        "run/sing-box",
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

    #[test]
    fn unfinished_storage_import_stops_even_after_the_profile_is_published() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join(".wayloom");
        let incoming = root.join(".storage-v2-progress/corplink/data/incoming");
        directory(&incoming)?;
        fs::write(incoming.join("config.json"), b"company")?;
        directory(&root.join("config"))?;
        fs::write(root.join("config/profile.json"), b"{}")?;
        assert!(open(home.path()).unwrap_err().to_string().contains(".storage-v2-progress"));
        assert_eq!(fs::read(incoming.join("config.json"))?, b"company");
        assert!(!root.join("corplink/data").exists());
        Ok(())
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn interrupted_service_link_is_finished_on_either_side_of_the_move() -> Result<()> {
        for moved in [false, true] {
            let home = tempfile::tempdir()?;
            let root = home.path().join(".wayloom");
            let source = root.join("config/service");
            let target = root.join("run/service");
            directory(&root.join("config"))?;
            let data = if moved { &target } else { &source };
            directory(data)?;
            fs::write(data.join("runtime.json"), "{}")?;
            let pending = root.join("config/.service-link");
            std::os::unix::fs::symlink("../run/service", &pending)?;
            open(home.path())?;
            open(home.path())?;
            assert_eq!(fs::read(source.join("runtime.json"))?, b"{}");
            assert_eq!(source.canonicalize()?, target.canonicalize()?);
            assert!(!pending.is_symlink());
        }
        Ok(())
    }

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

    #[test]
    #[cfg(target_os = "macos")]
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
}
