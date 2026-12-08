use super::{dns, macos, macos::output, manager};
use crate::config::{TUN_V4, TUN_V6};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path, process::Command, thread, time::Duration};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Route {
    device: String,
    device_index: u32,
    destination: String,
    gateway: String,
    host: bool,
}

impl Route {
    pub(crate) fn is_ipv6(&self) -> bool {
        self.gateway == TUN_V6
    }
}

fn routes_in(table: &str) -> Vec<Route> {
    table
        .lines()
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let (destination, gateway, flags, device) = (
                columns.next()?,
                columns.next()?,
                columns.next()?,
                columns.next()?,
            );
            let number = device.strip_prefix("utun")?;
            if number.parse::<u32>().is_err()
                || !matches!(gateway, TUN_V4 | TUN_V6)
                || !flags.contains('G')
                || flags.contains('I')
            {
                return None;
            }
            Some(Route {
                device: device.into(),
                device_index: unsafe {
                    libc::if_nametoindex(std::ffi::CString::new(device).ok()?.as_ptr())
                },
                destination: destination.into(),
                gateway: gateway.into(),
                host: flags.contains('H'),
            })
        })
        .collect()
}

pub(crate) fn routes() -> Result<Vec<Route>> {
    let table = output(Command::new("/usr/sbin/netstat").args(["-rnW"]))?;
    ensure!(
        table.lines().any(|line| line.starts_with("Destination")),
        "无法读取 macOS 路由表"
    );
    Ok(routes_in(&table))
}

fn interface_owns_gateway(interfaces: &str, route: &Route) -> bool {
    let mut device = "";
    for line in interfaces.lines() {
        if !line.starts_with(char::is_whitespace) {
            device = line.split(':').next().unwrap_or("");
        } else if device == route.device {
            let mut fields = line.split_whitespace();
            if matches!(fields.next(), Some("inet" | "inet6"))
                && fields.next() == Some(&route.gateway)
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn owned_routes() -> Result<Vec<Route>> {
    let interfaces = output(Command::new("/sbin/ifconfig").arg("-a"))?;
    Ok(routes()?
        .into_iter()
        .filter(|r| interface_owns_gateway(&interfaces, r))
        .collect())
}

pub(crate) fn route_families(routes: &[Route]) -> (bool, bool) {
    // auto_route 会将公网拆为多个前缀。忽略仅剩的主机或私网路由。
    let covers = |ip: std::net::IpAddr| {
        routes.iter().any(|r| {
            !r.host
                && r.is_ipv6() == ip.is_ipv6()
                && (r.destination == "default"
                    || route_destination(r)
                        .ok()
                        .and_then(|s| s.parse::<ipnet::IpNet>().ok())
                        .is_some_and(|net| net.contains(&ip)))
        })
    };
    (
        covers([1, 1, 1, 1].into()) && covers([140, 82, 112, 1].into()),
        covers(std::net::Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888).into()),
    )
}

pub(super) fn process_routes(job: &str) -> Result<Vec<Route>> {
    let Some(pid) = job
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = "))
    else {
        return Ok(Vec::new());
    };
    let pid: u32 = pid.parse()?;
    let files = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-p", &pid.to_string(), "-Fn"])
        .output()?;
    // Darwin 用控制套接字的 unit - 1 命名 utun。仅匹配受管 PID 自己打开的设备。
    let descriptors = String::from_utf8(files.stdout)?;
    let devices: Vec<_> = descriptors.lines().filter_map(utun_device).collect();
    Ok(owned_routes()?
        .into_iter()
        .filter(|r| r.device_index != 0 && devices.contains(&r.device))
        .collect())
}

pub(super) fn running_tun_interface() -> Result<Option<(String, u32)>> {
    if !macos::job_loaded(super::tun::JOB)? {
        return Ok(None);
    }
    let job = output(Command::new("/bin/launchctl").args(["print", super::tun::JOB]))?;
    let routes = process_routes(&job)?;
    let Some(first) = routes.first() else {
        return Ok(None);
    };
    ensure!(
        routes
            .iter()
            .all(|r| r.device == first.device && r.device_index == first.device_index),
        "受管 TUN 有多个路由接口"
    );
    Ok(Some((first.device.clone(), first.device_index)))
}

pub(super) fn peer_uses_interface(peer: std::net::IpAddr, interface: &str) -> Result<bool> {
    let family = if peer.is_ipv6() { "-inet6" } else { "-inet" };
    let route = output(Command::new("/sbin/route").args(["-n", "get", family, &peer.to_string()]))?;
    Ok(route.lines().any(|line| {
        line.trim()
            .strip_prefix("interface:")
            .is_some_and(|v| v.trim() == interface)
    }))
}

fn utun_device(line: &str) -> Option<String> {
    let socket = line
        .strip_prefix("n[ctl com.apple.net.utun_control id ")?
        .strip_suffix(']')?;
    let (_, unit) = socket.split_once(" unit ")?;
    Some(format!("utun{}", unit.parse::<u32>().ok()?.checked_sub(1)?))
}

// 特权后台只读取自己在卸载受管任务前写入的记录，客户端不能指定网卡、目标或网关。
pub(super) fn repair_routes(receipt: &Path) -> Result<()> {
    let saved: Vec<Route> = serde_json::from_slice(
        &fs::read(receipt).context("缺少后台记录的路由归属，无法自动删除")?,
    )?;
    ensure!(
        !saved.is_empty(),
        "后台未能核实原 TUN 进程持有的网卡，无法自动删除路由"
    );
    for route in &saved {
        let table = output(Command::new("/usr/sbin/netstat").args(["-rnW"]))?;
        if !routes_in(&table).contains(route) {
            continue;
        }
        let interfaces = output(Command::new("/sbin/ifconfig").arg("-a"))?;
        if interfaces.lines().any(|l| {
            l.split_once(':')
                .is_some_and(|(name, _)| name == route.device)
        }) && !interface_owns_gateway(&interfaces, route)
        {
            bail!("{} 已被重新分配，无法安全清理路由", route.device);
        }
        // 同一目的前缀可能还有另一个非接口限定路由，无法唯一定位时保留现场。
        let family = if route.gateway == TUN_V6 {
            "Internet6:"
        } else {
            "Internet:"
        };
        ensure!(
            table
                .lines()
                .skip_while(|l| *l != family)
                .skip(1)
                .take_while(|l| !l.is_empty())
                .filter(|line| {
                    let fields: Vec<_> = line.split_whitespace().take(4).collect();
                    fields.len() == 4 && fields[0] == route.destination && !fields[2].contains('I')
                })
                .count()
                == 1,
            "路由 {} 有多个出口，无法安全清理",
            route.destination
        );
        let destination = route_destination(route)?;
        output(Command::new("/sbin/route").args([
            "-n",
            "delete",
            if route.gateway == TUN_V4 {
                "-inet"
            } else {
                "-inet6"
            },
            if route.host { "-host" } else { "-net" },
            &destination,
            &route.gateway,
            "-ifp",
            &route.device,
        ]))
        .with_context(|| format!("释放 {} 上的路由 {} 失败", route.device, route.destination))?;
    }
    ensure!(
        !routes()?.iter().any(|r| saved.contains(r)),
        "TUN 路由尚未释放"
    );
    fs::remove_file(receipt)?;
    Ok(())
}

fn route_destination(route: &Route) -> Result<String> {
    // netstat 会把 1.0.0.0/8 写作 1，把 128.0.0.0/1 写作 128.0/1。
    if route.gateway == TUN_V6 || route.destination == "default" || route.host {
        return Ok(route.destination.clone());
    }
    let (ip, prefix) = route
        .destination
        .split_once('/')
        .map_or((route.destination.as_str(), None), |(ip, p)| (ip, Some(p)));
    let mut parts: Vec<u8> = ip
        .split('.')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()?;
    ensure!(parts.len() <= 4, "无效 IPv4 路由");
    let width = match prefix {
        Some(p) => p.parse::<u8>()?,
        None => (8 * parts.len()) as u8,
    };
    ensure!(width <= 32, "无效 IPv4 前缀");
    parts.resize(4, 0);
    Ok(format!(
        "{}.{}.{}.{}/{width}",
        parts[0], parts[1], parts[2], parts[3]
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum ProxyKind {
    Http,
    Https,
    Socks,
}

impl ProxyKind {
    fn keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Http => ("HTTP", "-setwebproxystate"),
            Self::Https => ("HTTPS", "-setsecurewebproxystate"),
            Self::Socks => ("SOCKS", "-setsocksfirewallproxystate"),
        }
    }
    fn set_command(self) -> &'static str {
        match self {
            Self::Http => "-setwebproxy",
            Self::Https => "-setsecurewebproxy",
            Self::Socks => "-setsocksfirewallproxy",
        }
    }
}

fn proxy_kinds(settings: &str, port: u16) -> Vec<ProxyKind> {
    let fields: BTreeMap<_, _> = settings
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_once(" : "))
        .collect();
    [ProxyKind::Http, ProxyKind::Https, ProxyKind::Socks]
        .into_iter()
        .filter(|kind| {
            let (key, _) = kind.keys();
            fields.get(format!("{key}Enable").as_str()) == Some(&"1")
                && fields.get(format!("{key}Proxy").as_str()) == Some(&"127.0.0.1")
                && fields
                    .get(format!("{key}Port").as_str())
                    .and_then(|v| v.parse::<u16>().ok())
                    == Some(port)
        })
        .collect()
}

pub(crate) fn effective_proxy(port: u16) -> Result<bool> {
    Ok(!proxy_kinds(
        &output(Command::new("/usr/sbin/scutil").arg("--proxy"))?,
        port,
    )
    .is_empty())
}

#[derive(Clone, Serialize, Deserialize)]
struct ProxyLease {
    service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_error: Option<String>,
    port: u16,
    kinds: Vec<ProxyKind>,
}

impl ProxyLease {
    fn new(service: String, port: u16) -> Self {
        Self {
            service: Some(service),
            service_error: None,
            port,
            kinds: vec![ProxyKind::Http, ProxyKind::Https, ProxyKind::Socks],
        }
    }

    fn current(&self, service: &str) -> Result<Vec<ProxyKind>> {
        let settings = dns::dictionary(&format!("Setup:/Network/Service/{service}/Proxies"))?;
        Ok(proxy_kinds(&settings, self.port)
            .into_iter()
            .filter(|k| self.kinds.contains(k))
            .collect())
    }

    fn release(&self) -> Result<()> {
        if let Some(id) = self.service.as_deref()
            && let Some(name) = dns::service_name(id)?
        {
            for kind in &self.kinds {
                if self.current(id)?.contains(kind) {
                    output(Command::new("/usr/sbin/networksetup").args([
                        kind.keys().1,
                        &name,
                        "off",
                    ]))?;
                }
            }
        }
        Ok(())
    }

    fn release_and_wait(&self) -> Result<()> {
        self.release()?;
        NetworkRelease {
            proxy: Some(self.clone()),
            ..Default::default()
        }
        .wait()
    }
}

pub(crate) fn ensure_proxy_detached(port: u16) -> Result<()> {
    let configured = match dns::active_physical_service()? {
        Some(id) => !proxy_kinds(
            &dns::dictionary(&format!("Setup:/Network/Service/{id}/Proxies"))?,
            port,
        )
        .is_empty(),
        None => false,
    };
    ensure!(
        !configured && !effective_proxy(port)?,
        "macOS 仍有代理指向 127.0.0.1:{port}，无法确认归属。请在系统设置的「网络 → 代理」中解除手工设置后重试，Wayloom 将保留本地监听"
    );
    Ok(())
}

// 只有已授权的后台读写这份记录。迁移失败时保留启用意图，停用中断时只继续释放。
#[derive(Default, Serialize, Deserialize)]
pub(super) struct TunProxy {
    pub(super) enabled: bool,
    lease: Option<ProxyLease>,
    acquiring: bool,
}

impl TunProxy {
    pub(super) fn migrating(&self) -> Result<bool> {
        if !self.enabled {
            return Ok(false);
        }
        let primary = dns::active_physical_service()?;
        Ok(self.acquiring
            || self
                .lease
                .as_ref()
                .is_none_or(|l| primary.is_none() || l.service != primary))
    }

    pub(super) fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        if self.enabled || self.lease.is_some() {
            crate::private_write(path, &serde_json::to_vec(self)?)
        } else {
            match fs::remove_file(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => Ok(other?),
            }
        }
    }

    fn detach(&mut self, path: &Path) -> Result<()> {
        if let Some(lease) = &self.lease {
            lease.release_and_wait()?;
            self.lease = None;
        }
        self.acquiring = false;
        self.save(path)
    }

    pub(super) fn disable(&mut self, path: &Path) -> Result<()> {
        self.enabled = false;
        self.save(path)?;
        self.detach(path)
    }

    pub(super) fn enable(&mut self, path: &Path, port: u16) -> Result<()> {
        let was_enabled = self.enabled;
        self.enabled = true;
        self.save(path)?;
        if let Err(err) = self.reconcile(path, port, true) {
            if !was_enabled {
                self.disable(path)
                    .with_context(|| format!("启用系统代理失败（{err:#}），撤销也失败"))?;
            }
            return Err(err);
        }
        Ok(())
    }

    pub(super) fn reconcile(&mut self, path: &Path, port: u16, explicit: bool) -> Result<()> {
        if !self.enabled {
            return if self.lease.is_some() {
                self.detach(path)
            } else {
                Ok(())
            };
        }
        let id = dns::primary_service()?;
        if self
            .lease
            .as_ref()
            .is_some_and(|l| l.service.as_ref() == Some(&id) && l.port == port)
            && !self.acquiring
            && (!explicit || macos::system_proxy(port)? == macos::SystemProxy::Active)
        {
            return Ok(());
        }
        self.detach(path)?;
        macos::guard_network(false, true)?;
        let settings = dns::dictionary(&format!("Setup:/Network/Service/{id}/Proxies"))?;
        ensure!(!macos::proxy_enabled(&settings), "当前网络服务已有系统代理");
        let name = dns::service_name(&id)?.context("当前网络服务已移除")?;
        let lease = ProxyLease::new(id.clone(), port);
        self.lease = Some(lease.clone());
        self.acquiring = true;
        self.save(path)?;
        for kind in &lease.kinds {
            output(Command::new("/usr/sbin/networksetup").args([
                kind.set_command(),
                &name,
                "127.0.0.1",
                &port.to_string(),
                "off",
            ]))?;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while lease.current(&id)? != lease.kinds
            || dns::primary_service()? != id
            || macos::system_proxy(port)? != macos::SystemProxy::Active
        {
            ensure!(
                std::time::Instant::now() < deadline,
                "macOS 系统代理尚未指向本地端口 {port}"
            );
            thread::sleep(Duration::from_millis(100));
        }
        self.acquiring = false;
        self.save(path)
    }

    pub(super) fn adopt(&mut self, path: &Path, service: String, port: u16) -> Result<()> {
        ensure!(dns::physical_service(&service)?, "旧租约的网络服务无效");
        let mut old = ProxyLease::new(service.clone(), port);
        old.kinds = old.current(&service)?;
        if old.kinds.is_empty() {
            return Ok(());
        }
        if let Some(held) = &self.lease {
            ensure!(
                held.service == old.service && held.port == port,
                "现有后台租约与旧租约不符"
            );
            return Ok(());
        }
        self.lease = Some(old);
        self.enabled = true;
        self.save(path)
    }
}

pub(crate) fn migrate_tun_proxy(path: &Path) -> Result<()> {
    let old: ProxyLease = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let id = old
        .service
        .as_deref()
        .context("无法确认旧系统代理所属网络服务")?;
    if !old.current(id)?.is_empty() {
        manager::adopt_proxy(id, old.port)?;
    }
    fs::remove_file(path)?;
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct NetworkRelease {
    routes: Vec<Route>,
    proxy: Option<ProxyLease>,
    #[serde(default)]
    pub(crate) suspended: bool,
    #[serde(default)]
    pub(crate) refresh_dns: bool,
}

impl NetworkRelease {
    pub(crate) fn from_saved(bytes: &[u8]) -> Result<Self> {
        let saved: serde_json::Value = serde_json::from_slice(bytes)?;
        let had_tun = saved["refresh_dns"].as_bool();
        let mut record: Self = serde_json::from_value(saved)?;
        // 旧版在没有受管 TUN 时会明确写入 false，却可能依据 applied.json 登记别人的路由。
        // 更早的记录没有该字段，此时仍保留原有归属证据。
        if had_tun == Some(false) {
            record.routes.clear();
        }
        Ok(record)
    }

    pub(crate) fn capture(tun: bool, proxy_port: Option<u16>, refresh_dns: bool) -> Result<Self> {
        let routes = if tun { owned_routes()? } else { Vec::new() };
        let mut proxy = None;
        if let Some(port) = proxy_port {
            let effective = output(Command::new("/usr/sbin/scutil").arg("--proxy"))?;
            let kinds = proxy_kinds(&effective, port);
            if !kinds.is_empty() {
                let service = dns::primary_service();
                proxy = Some(ProxyLease {
                    service_error: service.as_ref().err().map(|e| format!("{e:#}")),
                    service: service.ok(),
                    port,
                    kinds,
                });
            }
        }
        Ok(Self {
            routes,
            proxy,
            refresh_dns,
            suspended: false,
        })
    }

    pub(crate) fn remaining_routes(&self) -> Result<Vec<Route>> {
        if self.routes.is_empty() {
            return Ok(Vec::new());
        }
        Ok(routes()?
            .into_iter()
            .filter(|r| self.routes.contains(r))
            .collect())
    }

    pub(crate) fn pending(&self) -> Result<Option<String>> {
        let mut reasons = Vec::new();
        let routes = self.remaining_routes()?;
        if let Some(first) = routes.first() {
            reasons.push(format!(
                "TUN 路由仍占用（{}，{} 条）",
                first.device,
                routes.len()
            ));
        }
        if let Some(proxy) = &self.proxy {
            let effective = output(Command::new("/usr/sbin/scutil").arg("--proxy"))?;
            let active = proxy_kinds(&effective, proxy.port)
                .iter()
                .any(|k| proxy.kinds.contains(k));
            let endpoint = format!("macOS 系统代理仍指向 127.0.0.1:{}", proxy.port);
            match proxy.service.as_deref() {
                Some(id) if !proxy.current(id)?.is_empty() => reasons.push(endpoint),
                Some(id) if active => match dns::primary_service() {
                    Ok(current) if current == id => reasons.push(endpoint),
                    Err(e) => reasons.push(format!("{endpoint}，无法确认当前网络服务（{e:#}）")),
                    _ => {}
                },
                None if active => reasons.push(format!(
                    "{endpoint}，请检查系统代理设置（{}）",
                    proxy
                        .service_error
                        .as_deref()
                        .unwrap_or("无法确认所属网络服务")
                )),
                _ => {}
            }
        }
        Ok((!reasons.is_empty()).then(|| reasons.join("，")))
    }

    fn wait(&self) -> Result<()> {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while let Some(reason) = self.pending()? {
            ensure!(std::time::Instant::now() < deadline, "{reason}。可重试清理");
            thread::sleep(Duration::from_millis(150));
        }
        Ok(())
    }

    pub(crate) fn finish(&self, retry: bool) -> Result<()> {
        if retry || self.wait().is_err() {
            self.retry().context("清理网络接管失败")?;
            self.wait()?;
        }
        if self.refresh_dns {
            manager::refresh_dns()?;
        }
        Ok(())
    }

    pub(crate) fn release_proxy(&self) -> Result<()> {
        if let Some(proxy) = &self.proxy {
            proxy.release_and_wait()?;
        }
        Ok(())
    }

    fn retry(&self) -> Result<()> {
        self.release_proxy()?;
        if !self.remaining_routes()?.is_empty() {
            manager::repair_routes(self.suspended)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_tun_snapshot_does_not_keep_foreign_routes_pending() {
        let mut saved = serde_json::json!({
            "routes": [{"device":"utun7","device_index":7,"destination":"default",
                        "gateway":TUN_V4,"host":false}],
            "proxy":{"service":"previous-service","port":2080,"kinds":[]}
        });
        let read = |saved: &serde_json::Value| {
            NetworkRelease::from_saved(&serde_json::to_vec(saved).unwrap()).unwrap()
        };
        assert_eq!(read(&saved).routes.len(), 1);
        saved["refresh_dns"] = true.into();
        assert_eq!(read(&saved).routes.len(), 1);
        saved["refresh_dns"] = false.into();
        let record = read(&saved);
        assert!(record.routes.is_empty());
        assert!(record.proxy.is_some());
    }

    #[test]
    fn identifies_both_families_and_excludes_foreign_and_scoped_routes() {
        assert_eq!(
            utun_device("n[ctl com.apple.net.utun_control id 5 unit 8]").as_deref(),
            Some("utun7")
        );
        assert_eq!(utun_device("n[ctl other id 5 unit 8]"), None);
        let table = "1 172.30.254.1 UGSc utun7\n2000::/3 fd12:3456:789a::1 UGSc utun7\ndefault fe80::%utun2 UGcIg utun2\n128.0/1 172.30.254.1 UGScI utun7\ndefault 172.30.254.1 UGSc en0";
        let routes = routes_in(table);
        assert_eq!(routes.len(), 2);
        let interfaces = "utun7: flags=\n inet 172.30.254.1 --> 172.30.254.1\n inet6 fd12:3456:789a::1 prefixlen 126";
        assert!(routes.iter().all(|r| interface_owns_gateway(interfaces, r)));
        assert_eq!(route_destination(&routes[0]).unwrap(), "1.0.0.0/8");
        assert_eq!(
            route_destination(&routes_in("128.0/1 172.30.254.1 UGSc utun7")[0]).unwrap(),
            "128.0.0.0/1"
        );
        assert!(!interface_owns_gateway(
            &interfaces.replace("utun7", "utun8"),
            &routes[0]
        ));
    }

    #[test]
    fn tracks_each_loopback_proxy_without_claiming_foreign_or_nested_settings() {
        let settings = "  HTTPEnable : 1\n  HTTPProxy : 127.0.0.1\n  HTTPPort : 2080\n  HTTPSEnable : 1\n  HTTPSProxy : 127.0.0.1\n  HTTPSPort : 3128\n    SOCKSEnable : 1\n    SOCKSProxy : 127.0.0.1\n    SOCKSPort : 2080";
        assert_eq!(proxy_kinds(settings, 2080), [ProxyKind::Http]);
    }

    #[test]
    fn partial_or_scoped_routes_do_not_confirm_tun_recovery() {
        let mut routes = routes_in("10 172.30.254.1 UGSc utun7\n128/1 172.30.254.1 UGScI utun7");
        assert_eq!(route_families(&routes), (false, false));
        routes.extend(routes_in(
            "1 172.30.254.1 UGSc utun7\n128/1 172.30.254.1 UGSc utun7",
        ));
        assert_eq!(route_families(&routes), (true, false));
        routes.extend(routes_in("2000::/3 fd12:3456:789a::1 UGSc utun7"));
        assert_eq!(route_families(&routes), (true, true));
    }

    #[test]
    fn migration_keeps_intent_after_releasing_a_removed_service() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("lease.json");
        let mut proxy = TunProxy {
            enabled: true,
            acquiring: false,
            lease: Some(ProxyLease::new(
                "00000000-0000-4000-8000-000000000000".into(),
                2080,
            )),
        };
        proxy.save(&path)?;
        TunProxy::load(&path)?.detach(&path)?;
        proxy = TunProxy::load(&path)?;
        assert!(proxy.enabled && proxy.lease.is_none());
        proxy.disable(&path)?;
        assert!(!path.exists());
        Ok(())
    }
}
