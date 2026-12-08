use super::macos::{input, output};
use anyhow::{Context, Result, ensure};
use std::{net::IpAddr, process::Command};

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
