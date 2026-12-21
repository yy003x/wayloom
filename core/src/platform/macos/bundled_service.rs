use super::{manager, tun};
use anyhow::{Result, bail, ensure};
use std::{fs, io::ErrorKind, os::unix::process::CommandExt, path::Path, process::Command};

// launchd 始终从已授权的 App 启动。运行副本和候选槽位只能由管理员安装器写入。
pub fn run(role: &str) -> Result<()> {
    ensure!(unsafe { libc::geteuid() } == 0, "系统后台服务需要 root");
    let mut cmd = match role {
        "manager" => {
            if !Path::new(manager::INSTALLED).try_exists()? {
                return Ok(());
            }
            let mut cmd = Command::new(Path::new(manager::ROOT).join("current/local-proxy"));
            cmd.arg("service-manager").current_dir(manager::ROOT);
            cmd
        }
        "tun" => {
            // 重启系统后临时候选消失，只使用最后通过验证的配置。
            let config = match fs::read_to_string("/private/var/run/io.wayloom.tun.slot") {
                Ok(value) => match value.trim() {
                    "off" => return Ok(()),
                    slot @ ("slot-a" | "slot-b") => Path::new(tun::CONFIG)
                        .with_file_name(slot)
                        .join("runtime.json"),
                    _ => bail!("无效的 TUN 候选槽位"),
                },
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    if Path::new(tun::LEGACY_PLIST).try_exists()?
                        && Path::new(manager::MIGRATION_JOURNAL).try_exists()?
                    {
                        return Ok(());
                    }
                    let Some(config) = tun::installed_config()? else {
                        return Ok(());
                    };
                    config
                }
                Err(e) => return Err(e.into()),
            };
            let slot = config.parent().unwrap();
            let mut cmd = Command::new(slot.join("local-proxy"));
            cmd.arg("service-run")
                .arg(slot.join("sing-box"))
                .arg(&config)
                .current_dir(Path::new(tun::CONFIG).parent().unwrap());
            cmd
        }
        _ => bail!("未知的 App 后台服务"),
    };
    Err(cmd.exec().into())
}
