use super::macos::{input, output};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{CStr, c_char, c_void},
    net::IpAddr,
    process::Command,
};

// sing-box 默认用 TUN IPv4 /30 中紧随接口地址的地址处理 DNS。
const TUN_RESOLVER: &CStr = c"172.30.254.2";

unsafe extern "C" {
    fn wayloom_sync_tun_dns(session: *mut *mut c_void, address: *const c_char) -> i32;
    fn CFRelease(value: *const c_void);
}

#[derive(Default)]
pub(super) struct TunDns {
    session: *mut c_void,
}

impl TunDns {
    pub(super) fn publish(&mut self) -> Result<()> {
        let status = unsafe { wayloom_sync_tun_dns(&mut self.session, TUN_RESOLVER.as_ptr()) };
        ensure!(
            status == 0,
            "macOS 无法注册 TUN 临时 DNS（SystemConfiguration {status}）"
        );
        Ok(())
    }
}

impl Drop for TunDns {
    fn drop(&mut self) {
        if !self.session.is_null() {
            unsafe { CFRelease(self.session) };
        }
    }
}

fn default_servers(config: &str) -> Vec<&str> {
    // scutil 先列出普通应用的解析器，再列出指定接口的解析器。
    let global = config
        .split("\nDNS configuration (for ")
        .next()
        .unwrap_or("");
    let mut defaults = std::collections::BTreeMap::<u32, Vec<&str>>::new();
    for resolver in global.split("resolver #").skip(1) {
        let fields = resolver.lines().filter_map(|line| line.split_once(':'));
        if fields
            .clone()
            .any(|(k, v)| k.trim() == "domain" && !v.trim().is_empty())
        {
            continue;
        }
        // 多个 VPN 同时提供默认解析时，scutil 的显示顺序与实际搜索优先级可以不同。
        let order = fields
            .clone()
            .find(|(k, _)| k.trim() == "order")
            .and_then(|(_, v)| v.trim().parse().ok())
            .unwrap_or(200000);
        let servers = fields
            .filter(|(k, _)| k.trim().starts_with("nameserver["))
            .map(|(_, v)| v.trim());
        for server in servers {
            let candidates = defaults.entry(order).or_default();
            if !candidates.contains(&server) {
                candidates.push(server);
            }
        }
    }
    defaults
        .pop_first()
        .map(|(_, servers)| servers)
        .unwrap_or_default()
}

pub(super) fn check_default() -> Result<()> {
    let config = output(Command::new("/usr/sbin/scutil").arg("--dns"))?;
    let servers = default_servers(&config);
    ensure!(
        servers == [TUN_RESOLVER.to_str()?],
        "macOS 公网 DNS 尚未指向 Wayloom，当前为 {}。请检查其他 VPN 的默认 DNS 设置",
        if servers.is_empty() {
            "无".into()
        } else {
            servers.join("、")
        }
    );
    Ok(())
}

pub(super) fn dictionary(key: &str) -> Result<String> {
    input(
        Command::new("/usr/sbin/scutil").env("LC_ALL", "C"),
        format!("show {key}\n").as_bytes(),
    )
}

pub(super) fn field<'a>(dict: &'a str, name: &str) -> Option<&'a str> {
    dict.lines()
        .filter_map(|line| line.trim().split_once(" : "))
        .find_map(|(k, v)| (k == name).then_some(v))
}

pub(super) fn service_name(id: &str) -> Result<Option<String>> {
    let d = dictionary(&format!("Setup:/Network/Service/{id}"))?;
    if d == "No such key" {
        return Ok(None);
    }
    Ok(Some(
        field(&d, "UserDefinedName")
            .context("无法读取网络服务名称")?
            .into(),
    ))
}

pub(super) fn primary_service() -> Result<String> {
    active_physical_service()?.context("未找到活动的 Wi-Fi 或以太网服务")
}

pub(super) fn active_physical_service() -> Result<Option<String>> {
    for family in ["IPv4", "IPv6"] {
        let d = dictionary(&format!("State:/Network/Global/{family}"))?;
        if let Some(id) = field(&d, "PrimaryService")
            && physical_service(id)?
        {
            return Ok(Some(id.into()));
        }
    }
    Ok(None)
}

pub(super) fn physical_service(id: &str) -> Result<bool> {
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    {
        return Ok(false);
    }
    let iface = dictionary(&format!("Setup:/Network/Service/{id}/Interface"))?;
    Ok(matches!(
        field(&iface, "Type"),
        Some("Ethernet" | "IEEE80211")
    ))
}

fn read_dns(name: &str) -> Result<Vec<String>> {
    let value = output(
        Command::new("/usr/sbin/networksetup")
            .env("LC_ALL", "C")
            .args(["-getdnsservers", name]),
    )?;
    if value == format!("There aren't any DNS Servers set on {name}.") {
        return Ok(Vec::new());
    }
    let servers: Vec<_> = value.lines().map(String::from).collect();
    ensure!(
        !servers.is_empty()
            && servers.iter().all(|s| s
                .split('%')
                .next()
                .is_some_and(|ip| ip.parse::<IpAddr>().is_ok())),
        "无法读取网络服务的 DNS：{name}"
    );
    Ok(servers)
}

pub fn panel() -> Result<(String, Vec<String>)> {
    let name = service_name(&primary_service()?)?.context("找不到活动网络服务")?;
    let servers = read_dns(&name)?;
    Ok((name, servers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_default_dns_across_handoff_without_matching_split_or_scoped_resolvers() {
        let split = "resolver #1\n domain : corp.example\n nameserver[0] : 10.0.0.53\n";
        let wayloom = "resolver #2\n nameserver[0] : 172.30.254.2\n order : 100000\n";
        let vpn = "resolver #3\n nameserver[0] : 127.0.0.1\n nameserver[1] : ::1\n";
        for iface in ["en0", "en8"] {
            let scoped = format!(
                "DNS configuration (for scoped queries)\nresolver #1\n nameserver[0] : 172.30.254.2\n if_index : 9 ({iface})\n"
            );
            assert_eq!(
                default_servers(&format!("{split}{wayloom}{vpn}{scoped}")),
                ["172.30.254.2"]
            );
            assert_eq!(
                default_servers(&format!("{vpn} order : 102200\n{wayloom}{scoped}")),
                ["172.30.254.2"]
            );
            assert_eq!(
                default_servers(&format!("{vpn} order : 80000\n{wayloom}{scoped}")),
                ["127.0.0.1", "::1"]
            );
            assert!(default_servers(&format!("{split}{scoped}")).is_empty());
        }
        let gateway: std::net::Ipv4Addr = crate::config::TUN_V4.parse().unwrap();
        assert_eq!(
            std::net::Ipv4Addr::from(gateway.to_bits() + 1).to_string(),
            TUN_RESOLVER.to_str().unwrap()
        );
    }
}
