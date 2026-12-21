use super::{
    macos::{job_loaded, output},
    manager::{self, Request, TunManager},
};
use crate::Snapshot;
use anyhow::{Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const JOB: &str = "system/io.wayloom.tun";
pub(super) const LEGACY_JOB: &str = "system/io.localproxy.singbox-tun";
pub(super) const LEGACY_PLIST: &str = "/Library/LaunchDaemons/io.localproxy.singbox-tun.plist";
pub(crate) const CONFIG: &str = "/private/var/db/io.wayloom.tun/runtime.json";
pub(crate) fn managed_config(path: &Path) -> bool {
    let root = Path::new(CONFIG).parent().unwrap();
    path.strip_prefix(root).is_ok_and(|p| {
        matches!(
            p.to_str(),
            Some("slot-a/runtime.json" | "slot-b/runtime.json")
        )
    })
}
pub(super) const INSTALLED: &str = "/private/var/db/io.wayloom.services/tun.plist";

pub(super) fn belongs_to_app(info: &str) -> bool {
    info.lines().any(|line| {
        matches!(
            line.trim(),
            "parent bundle identifier = io.localproxy.app"
                | "parent bundle identifier = io.localproxy.shared-desktop"
        )
    })
}

pub(super) fn running_config() -> Result<Option<PathBuf>> {
    if !Path::new(INSTALLED).try_exists()? || !bundled_loaded()? {
        return Ok(None);
    }
    installed_config()
}

pub(super) fn installed_config() -> Result<Option<PathBuf>> {
    if !Path::new(INSTALLED).try_exists()? {
        return Ok(None);
    }
    let path = PathBuf::from(output(Command::new("/usr/bin/plutil").args([
        "-extract",
        "ProgramArguments.3",
        "raw",
        "-o",
        "-",
        INSTALLED,
    ]))?);
    ensure!(managed_config(&path), "活动 TUN 配置路径不符");
    Ok(Some(path))
}

// 新后台和迁移事务只检查自己的槽位，用户侧还要能停止尚未交接的旧服务。
pub(super) fn bundled_loaded() -> Result<bool> {
    Ok(job_loaded(JOB)? && super::service::job_pid(JOB)?.is_some())
}

pub(super) fn bundled_registered() -> Result<bool> {
    Ok(Path::new(INSTALLED).try_exists()? || bundled_loaded()?)
}

pub(super) fn legacy_registered() -> Result<bool> {
    Ok(Path::new(LEGACY_PLIST).try_exists()? || job_loaded(LEGACY_JOB)?)
}

pub(crate) fn loaded() -> Result<bool> {
    Ok(bundled_loaded()? || job_loaded(LEGACY_JOB)?)
}

pub(crate) fn registered() -> Result<bool> {
    Ok(bundled_registered()? || legacy_registered()?)
}

pub(crate) fn current_build() -> Result<bool> {
    match Request::Build.call() {
        Ok(build) => matches_build(&build),
        Err(_) => Ok(false),
    }
}

pub(super) fn matches_build(build: &str) -> Result<bool> {
    if !Path::new(INSTALLED).try_exists()? {
        return Ok(false);
    }
    let plist =
        output(Command::new("/usr/bin/plutil").args(["-convert", "json", "-o", "-", INSTALLED]))?;
    let value: serde_json::Value = serde_json::from_str(&plist)?;
    // 对照已经由管理员安装的版本。不同客户端可以共用同一套后台程序。
    Ok(value["EnvironmentVariables"]["LOCAL_PROXY_BUILD"].as_str() == Some(build))
}

pub(crate) fn start(s: &Snapshot) -> Result<()> {
    install(s, false)
}

pub(crate) fn refresh_network() -> Result<()> {
    Request::RefreshNetwork.call().map(|_| ())
}

pub(crate) fn install(s: &Snapshot, replace: bool) -> Result<()> {
    manager::prepare_tun()?;
    let kernel = s.tun_kernel();
    let request = if replace {
        Request::Replace(&kernel)
    } else {
        Request::Start(&kernel)
    };
    request.call()?;
    Ok(())
}

pub(crate) fn stop() -> Result<()> {
    if registered()? {
        TunManager::active()?.stop_or_suspend(Request::Stop)?;
    }
    Ok(())
}

pub(crate) fn suspend() -> Result<()> {
    TunManager::active()?.stop_or_suspend(Request::Suspend)
}

pub(crate) fn resume() -> Result<()> {
    TunManager::active()?.call(Request::Resume)?;
    Ok(())
}

pub(crate) fn logs() -> Result<String> {
    let manager = TunManager::active()?;
    if manager == TunManager::Bundled && !manager::is_installed()? {
        return Ok("TUN 后台尚未安装，暂无可读取的系统日志".into());
    }
    manager.call(Request::Logs)
}
