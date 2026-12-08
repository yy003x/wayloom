use super::{
    macos::{job_loaded, output},
    manager::{self, Request},
};
use crate::Snapshot;
use anyhow::{Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const JOB: &str = "system/io.localproxy.singbox-tun";
pub(crate) const CONFIG: &str = "/private/var/db/io.localproxy.singbox-tun/runtime.json";
pub(crate) fn managed_config(path: &Path) -> bool {
    let root = Path::new(CONFIG).parent().unwrap();
    path.strip_prefix(root).is_ok_and(|p| {
        matches!(
            p.to_str(),
            Some("runtime.json" | "slot-a/runtime.json" | "slot-b/runtime.json")
        )
    })
}
const INSTALLED: &str = "/Library/LaunchDaemons/io.localproxy.singbox-tun.plist";

pub(super) fn running_config() -> Result<Option<PathBuf>> {
    if !Path::new(INSTALLED).try_exists()? || !job_loaded(JOB)? {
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

pub(crate) fn loaded() -> Result<bool> {
    Ok(job_loaded(JOB)? || job_loaded("system/io.localproxy.tun")?)
}

pub(crate) fn registered() -> Result<bool> {
    Ok(Path::new(INSTALLED).try_exists()? || job_loaded(JOB)?)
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
    manager::prepare_tun(&s.profile)?;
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
        manager::ensure_installed()?;
        Request::Stop.call()?;
    }
    if job_loaded("system/io.localproxy.tun")? {
        manager::ensure_installed()?;
        Request::LegacyStop.call()?;
    }
    Ok(())
}

pub(crate) fn suspend() -> Result<()> {
    manager::ensure_installed()?;
    Request::Suspend.call()?;
    Ok(())
}

pub(crate) fn resume() -> Result<()> {
    Request::Resume.call()?;
    Ok(())
}

pub(crate) fn logs() -> Result<String> {
    if !manager::is_installed()? {
        return Ok("TUN 后台尚未安装，暂无可读取的系统日志".into());
    }
    if !registered()? && job_loaded("system/io.localproxy.tun")? {
        Request::LegacyLogs.call()
    } else {
        Request::Logs.call()
    }
}
