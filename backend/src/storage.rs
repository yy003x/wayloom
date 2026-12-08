use anyhow::Result;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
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

pub(crate) fn open(home: &Path) -> Result<crate::Controller> {
    let config = home.join(".config/wayloom");
    let cache = home.join(".cache/wayloom");
    let mut ctl = crate::Controller {
        dir: runtime_dir(home),
        state_dir: config.join("service"),
        profile_path: config.join("profile.json"),
        profile_issue: None,
    };
    for path in [&config, &cache, &ctl.dir, &ctl.state_dir] {
        private_dir(path)?;
    }
    let _lock = ctl.lock()?;
    if !ctl.path("token").try_exists()? {
        let token = crate::os::output(&mut std::process::Command::new("/usr/bin/uuidgen"))?;
        crate::private_write(&ctl.path("token"), token.as_bytes())?;
    }
    // 状态与停服使用生效记录。个人配置不可写时仍能释放代理。
    let prepare = || -> Result<()> {
        if !ctl.profile_path.try_exists()? {
            crate::private_write(&ctl.profile_path, crate::config::EXAMPLE.as_bytes())?;
        }
        Ok(())
    };
    ctl.profile_issue = prepare().err().map(|e| format!("{e:#}"));
    Ok(ctl)
}
