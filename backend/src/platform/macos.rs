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

// 直接读取钥匙串数据，保留密码的空白、换行与 Unicode 字节。
pub(crate) fn keychain_password(account: &str) -> Result<String> {
    use std::{ffi::c_void, ptr};
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain: *const c_void,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            len: *mut u32,
            data: *mut *mut u8,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainItemFreeContent(attrs: *mut c_void, data: *mut u8) -> i32;
    }
    let service = b"local-proxy.socks";
    let mut data = ptr::null_mut();
    let mut len = 0;
    let status = unsafe {
        SecKeychainFindGenericPassword(
            ptr::null(),
            service.len() as u32,
            service.as_ptr(),
            account.len().try_into()?,
            account.as_ptr(),
            &mut len,
            &mut data,
            ptr::null_mut(),
        )
    };
    ensure!(status == 0, "钥匙串返回 {status}");
    if data.is_null() {
        ensure!(len == 0, "钥匙串返回了无效的数据");
        return Ok(String::new());
    }
    let value = unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec();
    unsafe { SecKeychainItemFreeContent(ptr::null_mut(), data) };
    Ok(String::from_utf8(value)?)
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
pub(crate) fn mixed_uses_launcher() -> Result<bool> {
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
    Ok(job["ProgramArguments"][1] == "service-run")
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
pub(crate) fn start_mixed(dir: &Path) -> Result<()> {
    let (domain, _, plist) = service()?;
    let cfg = dir.join("runtime.json");
    let value = serde_json::json!({"Label":LABEL,"ProgramArguments":[std::env::current_exe()?,"service-run",kernel()?,cfg],
       "RunAtLoad":true,"KeepAlive":{"SuccessfulExit":false},"ThrottleInterval":8,
       "WorkingDirectory":dir,"Umask":63});
    let xml = input(
        Command::new("/usr/bin/plutil").args(["-convert", "xml1", "-o", "-", "-"]),
        &serde_json::to_vec(&value)?,
    )?;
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
pub(crate) fn stop_mixed() -> Result<()> {
    let (_, label, plist) = service()?;
    if loaded()? {
        output(Command::new("/bin/launchctl").args(["bootout", &label]))?;
        for _ in 0..60 {
            if !loaded()? {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        ensure!(!loaded()?, "旧服务仍在停止中");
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
