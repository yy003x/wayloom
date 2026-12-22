use anyhow::{Context, Result, bail};
use std::{
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Launch,
    Probe,
    Activate,
    Rollback,
}

// 平台保留进程及系统句柄。只有平台确认内核控制接口就绪且入口已接管后才返回成功。
pub fn start(
    timeout: Duration,
    mut platform: impl FnMut(Step) -> Result<serde_json::Value>,
) -> Result<()> {
    platform(Step::Launch)?;
    let outcome = (|| {
        let deadline = Instant::now() + timeout;
        loop {
            let response = platform(Step::Probe)?;
            if response["version"].as_str().is_some_and(|s| !s.is_empty()) {
                platform(Step::Activate)?;
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("sing-box 或所请求的系统代理未就绪，见服务日志");
            }
            thread::sleep(Duration::from_millis(150));
        }
    })();
    if let Err(e) = outcome {
        platform(Step::Rollback)
            .with_context(|| format!("启动失败（{e:#}），释放网络资源也失败"))?;
        return Err(e);
    }
    Ok(())
}

#[cfg(any(windows, test))]
pub fn activation_checks(profile: &crate::Profile) -> Vec<&str> {
    if !profile.tun {
        return Vec::new();
    }
    profile
        .tun_checks
        .required_targets(profile.mode)
        .map(|(_, url)| url)
        .collect()
}

// Windows 宿主另行接管系统代理和 TUN 验收。随机生成的候选控制令牌不改变转发行为。
#[cfg(any(windows, test))]
pub(crate) fn session_key(profile: &crate::Profile, mut kernel: serde_json::Value) -> Result<String> {
    kernel["experimental"]["clash_api"]["secret"].take();
    Ok(crate::profile_revision(&serde_json::to_string(&(
        kernel, profile.system_proxy, activation_checks(profile),
    ))?))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::Snapshot;
    use serde_json::{Value, json};
    use std::{
        net::TcpListener,
        process::{Command, Stdio},
    };

    #[test]
    fn session_reuse_depends_on_rendered_config_and_required_checks() -> Result<()> {
        let mut snapshot: Snapshot = serde_json::from_value(json!({
            "profile":serde_json::from_str::<Value>(crate::config::DEFAULT_PROFILE)?,
            "secret":"a".repeat(32)
        }))?;
        let key = |s: &Snapshot| session_key(&s.profile, s.render_config(false, None, "lo0")?);
        let first = key(&snapshot)?;
        snapshot.secret = "b".repeat(32);
        snapshot.profile.tun_checks.company_url = Some("https://corp.example/".into());
        assert_eq!(key(&snapshot)?, first);
        snapshot.profile.system_proxy = true;
        assert_ne!(key(&snapshot)?, first);
        snapshot.profile.system_proxy = false;
        snapshot.profile.mixed_port += 2;
        assert_ne!(key(&snapshot)?, first);
        snapshot.profile.tun = true;
        let optional = key(&snapshot)?;
        snapshot.profile.tun_checks.required.push("company".into());
        assert_ne!(key(&snapshot)?, optional);
        Ok(())
    }

    #[test]
    fn accepts_live_kernel_version_and_releases_a_timed_out_start() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let config = dir.path().join("kernel.json");
        let cfg = json!({"log":{"disabled":true},"outbounds":[{"type":"direct","tag":"direct"}],
            "experimental":{"clash_api":{"external_controller":format!("127.0.0.1:{port}"),"secret":"local-test"}}});
        std::fs::write(&config, serde_json::to_vec(&cfg)?)?;
        for timeout in [Duration::from_secs(5), Duration::ZERO] {
            let mut kernel = None;
            let mut probes = 0;
            let mut accepted = false;
            let outcome = start(timeout, |step| {
                match step {
                    Step::Launch => {
                        // 延迟真正的内核启动，验证进程存在但 API 还不能用的窗口。
                        kernel = Some(
                            Command::new("/bin/sh")
                                .args(["-c", "sleep 0.3; exec \"$@\"", "wayloom-test"])
                                .arg(crate::speedtest::kernel()?)
                                .args(["run", "-c"])
                                .arg(&config)
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn()?,
                        );
                    }
                    Step::Probe => {
                        probes += 1;
                        return Ok(crate::platform::service::api_for_pid(
                            kernel.as_ref().unwrap().id(),
                            port,
                            "local-test",
                            "version",
                        )
                        .unwrap_or(Value::Null));
                    }
                    Step::Activate => accepted = true,
                    Step::Rollback => {
                        let mut child = kernel.take().unwrap();
                        let killed = child.kill();
                        child.wait()?;
                        killed?;
                    }
                }
                Ok(Value::Null)
            });
            if let Some(mut child) = kernel.take() {
                let killed = child.kill();
                child.wait()?;
                killed?;
            }
            if timeout.is_zero() {
                assert!(outcome.is_err() && !accepted);
            } else {
                outcome?;
                assert!(accepted && probes > 1);
            }
        }
        Ok(())
    }
}
