use super::super::private_write;
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsStr,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const LABEL: &str = "io.localproxy.mixed";
pub(crate) const LOOPBACK_DEVICE: &str = "lo0";

pub(crate) fn check_ports(ports: &[u16], switching: bool) -> Result<()> {
    // root TUN 刚退出时，普通用户的 bind 可能被 TIME_WAIT 拒绝。
    // 有监听者的普通启动立即报冲突，已知切换或无人监听的释放过程才等待。
    let deadline = std::time::Instant::now() + Duration::from_secs(35);
    for &port in ports {
        loop {
            match std::net::TcpListener::bind(("127.0.0.1", port)) {
                Ok(_) => break,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::AddrInUse
                        && std::time::Instant::now() < deadline
                    {
                        let address = ([127, 0, 0, 1], port).into();
                        if switching
                            || std::net::TcpStream::connect_timeout(
                                &address,
                                Duration::from_millis(200),
                            )
                            .is_err_and(|err| err.kind() == std::io::ErrorKind::ConnectionRefused)
                        {
                            thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                    }
                    return Err(e).with_context(|| format!("本地端口 {port} 无法绑定"));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn output(c: &mut Command) -> Result<String> {
    let o = c.output().context("无法启动系统命令")?;
    if !o.status.success() {
        bail!(
            "{}",
            String::from_utf8_lossy(if o.stderr.is_empty() {
                &o.stdout
            } else {
                &o.stderr
            })
            .trim()
        );
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().into())
}

pub(crate) fn input(c: &mut Command, data: &[u8]) -> Result<String> {
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pipe = child.stdin.take().unwrap();
    let o = thread::scope(|s| -> Result<_> {
        let writer = s.spawn(move || {
            let mut p = pipe;
            p.write_all(data)
        });
        let o = child.wait_with_output()?;
        let wrote = writer.join().map_err(|_| anyhow::anyhow!("管道写入中断"))?;
        if o.status.success() {
            wrote?;
        }
        Ok(o)
    })?;
    ensure!(
        o.status.success(),
        "{}",
        String::from_utf8_lossy(if o.stderr.is_empty() {
            &o.stdout
        } else {
            &o.stderr
        })
        .trim()
    );
    Ok(String::from_utf8_lossy(&o.stdout).trim().into())
}

pub(crate) fn kernel() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if let Some(bundle) = exe
        .ancestors()
        .find(|p| p.extension() == Some(OsStr::new("app")))
    {
        let bundled = bundle.join("Contents/Helpers/sing-box");
        ensure!(bundled.is_file(), "App 内缺少 sing-box");
        return Ok(bundled);
    }
    let brew = PathBuf::from("/opt/homebrew/opt/sing-box/bin/sing-box");
    ensure!(brew.is_file(), "未安装 sing-box，请执行 make deps");
    Ok(brew)
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemProxy {
    Active,
    Inactive,
    Other,
}

pub(crate) fn system_proxy(port: u16) -> Result<SystemProxy> {
    let settings = output(Command::new("/usr/sbin/scutil").arg("--proxy"))?;
    Ok(matches_system_proxy(&settings, port))
}

fn matches_system_proxy(settings: &str, port: u16) -> SystemProxy {
    // scutil 的顶层字典是当前生效配置，嵌套字典可能描述其他接口。
    let fields: std::collections::BTreeMap<_, _> = settings
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_once(" : "))
        .collect();
    let mut enabled = 0;
    for (&key, &value) in &fields {
        let Some(kind) = key.strip_suffix("Enable") else {
            continue;
        };
        if value != "1" {
            continue;
        }
        let host = fields.get(format!("{kind}Proxy").as_str()).copied();
        let target = fields
            .get(format!("{kind}Port").as_str())
            .and_then(|v| v.parse::<u16>().ok());
        if !matches!(kind, "HTTP" | "HTTPS" | "SOCKS")
            || host != Some("127.0.0.1")
            || target != Some(port)
        {
            return SystemProxy::Other;
        }
        enabled += 1;
    }
    if enabled == 3 {
        SystemProxy::Active
    } else {
        SystemProxy::Inactive
    }
}

pub(super) fn proxy_enabled(settings: &str) -> bool {
    settings
        .lines()
        .filter_map(|l| l.strip_prefix("  "))
        .any(|field| !field.starts_with(' ') && field.ends_with("Enable : 1"))
}

fn public_tunnel(table: &str) -> Option<&str> {
    table.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let destination = fields.next()?;
        let flags = fields.nth(1)?;
        let interface = fields.next()?;
        // macOS 为多个 utun 保留带 I 标志的接口专属默认路由，它们不会接管整机公网。
        let public = matches!(
            destination,
            "default"
                | "0/1"
                | "0.0/1"
                | "0.0.0.0/1"
                | "128.0/1"
                | "128.0.0.0/1"
                | "0/2"
                | "64/2"
                | "128/2"
                | "192/2"
                | "::/1"
                | "8000::/1"
                | "2000::/3"
                | "2000::/4"
                | "3000::/4"
        );
        (public && !flags.contains('I') && interface.starts_with("utun")).then_some(interface)
    })
}

pub(crate) fn guard_network(tun: bool, system_proxy: bool) -> Result<()> {
    if tun {
        let table = output(Command::new("/usr/sbin/netstat").arg("-rn"))?;
        if let Some(dev) = public_tunnel(&table) {
            bail!("公网路由由 {dev} 接管；请先关闭已有公网 TUN");
        }
        let route = output(Command::new("/sbin/route").args(["-n", "get", "1.1.1.1"]))?;
        ensure!(
            !route
                .lines()
                .any(|l| l.trim().starts_with("interface: utun")),
            "公网流量正通过其他 utun，请先退出已有的公网 TUN"
        );
    }
    if system_proxy {
        let proxy = output(Command::new("/usr/sbin/scutil").arg("--proxy"))?;
        ensure!(
            !proxy_enabled(&proxy),
            "已有 macOS 系统代理，请先关闭后再启用本项目系统代理"
        );
    }
    Ok(())
}
fn service() -> Result<(String, String, PathBuf)> {
    let uid = output(Command::new("/usr/bin/id").arg("-u"))?;
    let domain = format!("gui/{uid}");
    let label = format!("{domain}/{LABEL}");
    let plist =
        PathBuf::from(std::env::var("HOME")?).join(format!("Library/LaunchAgents/{LABEL}.plist"));
    Ok((domain, label, plist))
}
pub(crate) fn loaded() -> Result<bool> {
    let (_, label, _) = service()?;
    job_loaded(&label)
}
pub(crate) fn mixed_job() -> Result<String> {
    Ok(service()?.1)
}
pub(crate) fn mixed_uses_launcher(config: &Path) -> Result<bool> {
    let (_, _, plist) = service()?;
    if !plist.try_exists()? {
        return Ok(false);
    }
    let json = output(
        Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(plist),
    )?;
    let job: serde_json::Value = serde_json::from_str(&json)?;
    Ok(job["ProgramArguments"][1] == "service-mixed-run"
        && job["ProgramArguments"][3].as_str().map(Path::new) == Some(config))
}

// 仅接管本应用两个历史目录中的旧启动项。迁移使用已交给内核的配置，不应用编辑中的个人配置。
pub(crate) fn upgrade_mixed_launcher(cache: &Path, state: &Path) -> Result<()> {
    let (domain, job, plist) = service()?;
    if !plist.try_exists()? {
        return Ok(());
    }
    let original = fs::read(&plist)?;
    let json = input(
        Command::new("/usr/bin/plutil").args(["-convert", "json", "-o", "-", "-"]),
        &original,
    )?;
    let old: serde_json::Value = serde_json::from_str(&json)?;
    let args = &old["ProgramArguments"];
    let Some(config) = args[3].as_str().map(Path::new) else {
        return Ok(());
    };
    let legacy = PathBuf::from(std::env::var("HOME")?)
        .join("Library/Application Support/local-proxy/runtime.json");
    if old["Label"] != LABEL
        || args[1] != "service-run"
        || (config != legacy && config != cache.join("runtime.json"))
    {
        return Ok(());
    }
    let persistent = state.join("runtime.json");
    let source = if config.try_exists()? {
        config
    } else {
        &persistent
    };
    let mut accepted: serde_json::Value = serde_json::from_slice(&fs::read(source)?)?;
    crate::rule_data::persist_mixed_rules(&mut accepted, state)?;
    let remote_rules = accepted["route"]["rule_set"]
        .as_array()
        .is_some_and(|sets| sets.iter().any(|s| s["type"] == "remote"));
    let accepted = serde_json::to_vec(&accepted)?;
    input(
        Command::new(kernel()?).args(["check", "-c", "/dev/stdin"]),
        &accepted,
    )?;
    private_write(&persistent, &accepted)?;
    let next = mixed_plist(state, cache)?;
    let running = job_loaded(&job)?;
    private_write(&plist, next.as_bytes())?;
    if !running {
        return Ok(());
    }
    let bootstrap = || {
        output(
            Command::new("/bin/launchctl")
                .arg("bootstrap")
                .arg(&domain)
                .arg(&plist),
        )
    };
    let wait_ready = |config: &Path| -> Result<()> {
        let deadline =
            std::time::Instant::now() + Duration::from_secs(if remote_rules { 60 } else { 7 });
        loop {
            match super::service::ready(&job, config) {
                Ok(()) => return Ok(()),
                Err(e) if std::time::Instant::now() >= deadline => {
                    return Err(e.context("mixed 启动项未就绪"));
                }
                Err(_) => {}
            }
            thread::sleep(Duration::from_millis(120));
        }
    };
    // launchd 沿用注册时的 WorkingDirectory。先落盘新启动项，再短暂卸载已加载的旧任务。
    let mut unloaded = false;
    let upgraded = (|| -> Result<()> {
        unload_mixed(&job)?;
        unloaded = true;
        bootstrap()?;
        wait_ready(&persistent)
    })();
    if let Err(err) = upgraded {
        let rollback = || -> Result<()> {
            private_write(&plist, &original)?;
            if job_loaded(&job)? {
                if !unloaded {
                    return Ok(());
                }
                unload_mixed(&job)?;
            }
            // 旧缓存可能已经被清理，用同一份已验收的内容恢复其启动入口。
            crate::storage::private_dir(config.parent().context("旧 mixed 配置缺少父目录")?)?;
            private_write(config, &accepted)?;
            bootstrap()?;
            wait_ready(config)
        };
        rollback().with_context(|| format!("迁移 mixed 失败（{err:#}），恢复原启动项也失败"))?;
        return Err(err);
    }
    Ok(())
}
pub(crate) fn job_loaded(label: &str) -> Result<bool> {
    let result = Command::new("/bin/launchctl")
        .args(["print", label])
        .output()?;
    if result.status.success() {
        return Ok(true);
    }
    let err = String::from_utf8_lossy(&result.stderr);
    ensure!(
        err.contains("Could not find service") || result.status.code() == Some(113),
        "launchctl: {}",
        err.trim()
    );
    Ok(false)
}
fn mixed_plist(dir: &Path, cache: &Path) -> Result<String> {
    let cfg = dir.join("runtime.json");
    let value = serde_json::json!({"Label":LABEL,"ProgramArguments":[std::env::current_exe()?,"service-mixed-run",kernel()?,cfg,cache],
       "RunAtLoad":true,"KeepAlive":{"SuccessfulExit":false},"ThrottleInterval":8,
       "WorkingDirectory":dir,"Umask":63});
    input(
        Command::new("/usr/bin/plutil").args(["-convert", "xml1", "-o", "-", "-"]),
        &serde_json::to_vec(&value)?,
    )
}
pub(crate) fn start_mixed(dir: &Path, cache: &Path) -> Result<()> {
    let (domain, _, plist) = service()?;
    let xml = mixed_plist(dir, cache)?;
    fs::create_dir_all(plist.parent().unwrap())?;
    private_write(&plist, xml.as_bytes())?;
    if let Err(e) = output(
        Command::new("/bin/launchctl")
            .arg("bootstrap")
            .arg(domain)
            .arg(&plist),
    ) {
        let _ = fs::remove_file(&plist);
        return Err(e);
    }
    Ok(())
}
fn unload_mixed(label: &str) -> Result<()> {
    output(Command::new("/bin/launchctl").args(["bootout", label]))?;
    for _ in 0..60 {
        if !job_loaded(label)? {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    ensure!(!job_loaded(label)?, "旧服务仍在停止中");
    Ok(())
}
pub(crate) fn stop_mixed() -> Result<()> {
    let (_, label, plist) = service()?;
    if job_loaded(&label)? {
        unload_mixed(&label)?;
    }
    if plist.exists() {
        fs::remove_file(plist)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_ipv6_tunnels_without_matching_interface_scoped_defaults() {
        let scoped = "default fe80::%utun2 UGcIg utun2";
        assert_eq!(public_tunnel(scoped), None);
        assert_eq!(
            public_tunnel(&format!("{scoped}\n2000::/3 fd00::1 UGSc utun4")),
            Some("utun4")
        );
        assert_eq!(public_tunnel("default fd00::1 UGS utun3"), Some("utun3"));
    }

    #[test]
    fn waits_for_the_previous_listener_only_during_a_switch() -> Result<()> {
        let old = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let port = old.local_addr()?.port();
        assert!(check_ports(&[port], false).is_err());
        let releasing = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            drop(old);
        });
        check_ports(&[port], true)?;
        releasing.join().unwrap();
        Ok(())
    }

    #[test]
    fn checks_effective_proxy_endpoints_before_reusing_a_running_service() -> Result<()> {
        let mut settings = String::from("<dictionary> {\n");
        for proto in ["HTTP", "HTTPS", "SOCKS"] {
            settings.push_str(&format!(
                "  {proto}Enable : 1\n  {proto}Proxy : 127.0.0.1\n  {proto}Port : 12080\n"
            ));
        }
        assert!(matches_system_proxy(&settings, 12080) == SystemProxy::Active);
        assert!(
            matches_system_proxy(&settings.replace("HTTPEnable : 1", "HTTPEnable : 0"), 12080)
                == SystemProxy::Inactive
        );
        assert!(matches_system_proxy(&settings, 2080) == SystemProxy::Other);
        assert!(
            matches_system_proxy(&(settings + "  ProxyAutoConfigEnable : 1\n}"), 12080)
                == SystemProxy::Other
        );
        Ok(())
    }
}
