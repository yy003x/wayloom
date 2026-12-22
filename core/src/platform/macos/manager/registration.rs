use super::{app_bundle, output, service, tun};
use crate::platform::macos::job_info;
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const MANAGER: &str = "system/io.wayloom.manager";

#[derive(Debug, PartialEq, Eq)]
enum Job {
    Missing,
    Current,
    Outdated,
    SpawnFailed,
}

impl Job {
    fn inspect(info: Option<&str>, build: &str) -> Result<Self> {
        let Some(info) = info else {
            return Ok(Self::Missing);
        };
        ensure!(
            tun::belongs_to_app(info),
            "系统后台服务未归属 Wayloom，已停止操作"
        );
        // 已启用的服务仍可能持有升级前的启动签名约束。部分系统不打印父包版本。
        let version = info
            .lines()
            .find_map(|line| line.trim().strip_prefix("parent bundle version = "));
        if version.is_some_and(|v| v != build) || info.contains("needs LWCR update") {
            return Ok(Self::Outdated);
        }
        if info
            .lines()
            .any(|line| line.trim() == "job state = spawn failed")
        {
            return Ok(Self::SpawnFailed);
        }
        Ok(Self::Current)
    }
}

struct Registration {
    manager: Job,
    tun: Job,
}

impl Registration {
    fn read(build: &str) -> Result<Self> {
        Ok(Self {
            manager: Job::inspect(job_info(MANAGER)?.as_deref(), build)?,
            tun: Job::inspect(job_info(tun::JOB)?.as_deref(), build)?,
        })
    }

    fn current(&self) -> bool {
        self.manager == Job::Current && self.tun == Job::Current
    }

    fn check(&self) -> Result<()> {
        for (name, job) in [("管理", &self.manager), ("TUN", &self.tun)] {
            let reason = match job {
                Job::Current => continue,
                Job::Missing => "尚未加载，请在系统设置的「后台 App 活动」中允许 Wayloom",
                Job::Outdated => "的启动注册与当前 App 签名或构建不匹配",
                Job::SpawnFailed => "启动失败，macOS 未能启动随 App 安装的程序",
            };
            bail!("{name}服务{reason}。请停止代理后在「设置 → TUN 后台服务」点击「安装」");
        }
        Ok(())
    }

    fn action(&self, tun_running: bool, manager_running: bool) -> Result<&'static str> {
        // 注销会终止进程。正在工作的 TUN 仍需要原管理服务释放路由和系统代理。
        if tun_running {
            // 管理服务已退出时只恢复停止入口，等用户停止 TUN 后再更新其注册。
            if self.manager != Job::Current && !manager_running {
                return Ok("refresh-manager");
            }
            self.check()?;
        }
        Ok(
            match (self.manager != Job::Current, self.tun != Job::Current) {
                (true, true) => "refresh-both",
                (true, false) => "refresh-manager",
                (false, true) => "refresh-tun",
                (false, false) => "register",
            },
        )
    }
}

fn app_path(exe: &Path) -> &Path {
    app_bundle(exe).unwrap_or(Path::new("/Applications/Wayloom.app"))
}

fn property(app: &Path, key: &str) -> Result<String> {
    output(
        Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-", "--"])
            .arg(app.join("Contents/Info.plist")),
    )
}

fn invoke(app: &Path, action: &str) -> Result<()> {
    ensure!(
        app.join("Contents/Library/LaunchDaemons/io.wayloom.tun.plist")
            .is_file(),
        "请先安装支持 App 后台服务的 Wayloom.app"
    );
    let name = property(app, "CFBundleExecutable")?;
    output(
        Command::new(app.join("Contents/MacOS").join(name)).args(["--background-services", action]),
    )
    .context("请检查 Wayloom 的后台服务注册和系统授权")?;
    Ok(())
}

fn installed() -> Result<Registration> {
    let exe = std::env::current_exe()?;
    Registration::read(&property(app_path(&exe), "CFBundleVersion")?)
}

pub(super) fn needs_update() -> Result<bool> {
    Ok(!installed()?.current())
}

pub(super) fn check() -> Result<()> {
    installed()?.check()
}

pub(super) fn register() -> Result<()> {
    let exe = std::env::current_exe()?;
    let app = app_path(&exe);
    let build = property(app, "CFBundleVersion")?;
    let before = Registration::read(&build)?;
    let tun_running = !before.current() && tun::bundled_loaded()?;
    let manager_running =
        tun_running && before.manager != Job::Missing && service::job_pid(MANAGER)?.is_some();
    let action = before.action(tun_running, manager_running)?;
    invoke(app, action)?;
    // SMAppService 返回时 launchd 可能仍在交接。直到两个任务都属于当前构建才允许替换内核。
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let actual = Registration::read(&build)?;
        if actual.current() || Instant::now() >= deadline {
            return actual.check();
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub(super) fn unregister() -> Result<()> {
    invoke(app_path(&std::env::current_exe()?), "unregister")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_jobs_can_still_have_an_old_launch_constraint() -> Result<()> {
        let info = "parent bundle identifier = io.localproxy.app\n\tparent bundle version = 6\n\tjob state = running";
        let manager = Job::inspect(Some(info), "7")?;
        let failed = "parent bundle identifier = io.localproxy.app\nparent bundle version = 7\njob state = spawn failed\nproperties = runatload | needs LWCR update | has LWCR";
        let tun = Job::inspect(Some(failed), "7")?;
        let services = Registration { manager, tun };
        assert_eq!(services.action(false, true)?, "refresh-both");
        assert!(
            services
                .action(true, true)
                .unwrap_err()
                .to_string()
                .contains("停止代理")
        );
        assert!(services.check().unwrap_err().to_string().contains("签名"));
        Ok(())
    }

    #[test]
    fn a_dead_manager_can_be_repaired_without_stopping_the_live_tun() -> Result<()> {
        let services = Registration {
            manager: Job::Outdated,
            tun: Job::Outdated,
        };
        assert_eq!(services.action(true, false)?, "refresh-manager");
        let repaired = Registration {
            manager: Job::Current,
            ..services
        };
        assert!(repaired.action(true, true).is_err());
        assert_eq!(repaired.action(false, true)?, "refresh-tun");
        Ok(())
    }

    #[test]
    fn only_the_affected_job_is_refreshed() -> Result<()> {
        let info = "parent bundle identifier = io.localproxy.app\nparent bundle version = 7\nstate = not running\nlast exit code = 0";
        let mut services = Registration {
            manager: Job::inspect(Some(info), "7")?,
            tun: Job::inspect(Some(info), "7")?,
        };
        assert_eq!(services.action(true, true)?, "register");
        services.tun = Job::inspect(Some(info), "8")?;
        assert_eq!(services.action(false, true)?, "refresh-tun");
        services.tun = Job::Current;
        services.manager = Job::inspect(None, "7")?;
        assert_eq!(services.action(false, false)?, "refresh-manager");
        assert!(
            services
                .check()
                .unwrap_err()
                .to_string()
                .contains("后台 App 活动")
        );
        Ok(())
    }

    #[test]
    fn missing_version_does_not_override_ownership_or_launch_failure() -> Result<()> {
        assert!(Job::inspect(Some("parent bundle identifier = another.app"), "7").is_err());
        let info = "parent bundle identifier = io.localproxy.shared-desktop";
        assert_eq!(Job::inspect(Some(info), "7")?, Job::Current);
        let failed = format!("{info}\njob state = spawn failed");
        assert_eq!(Job::inspect(Some(&failed), "7")?, Job::SpawnFailed);
        Ok(())
    }
}
