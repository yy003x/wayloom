use super::macos::{input, output};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, net::IpAddr, process::Command};

const LEGACY_PLACEHOLDER: &str = "114.114.114.114";
const STATE: &str = "/private/var/db/io.localproxy.manager/network-dns.json";

#[derive(Deserialize)]
struct Backup {
    original: Vec<String>,
}

impl Backup {
    fn restore_to(&self, current: &[String]) -> Option<&[String]> {
        (current == [LEGACY_PLACEHOLDER] && current != self.original).then_some(&self.original)
    }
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

fn write_dns(name: &str, servers: &[String]) -> Result<()> {
    let mut cmd = Command::new("/usr/sbin/networksetup");
    cmd.env("LC_ALL", "C").args(["-setdnsservers", name]);
    if servers.is_empty() {
        cmd.arg("Empty");
    } else {
        cmd.args(servers);
    }
    output(&mut cmd)?;
    ensure!(read_dns(name)? == servers, "DNS 设置未生效：{name}");
    Ok(())
}

pub fn panel() -> Result<(String, Vec<String>)> {
    let name = service_name(&primary_service()?)?.context("找不到活动网络服务")?;
    let servers = read_dns(&name)?;
    Ok((name, servers))
}

// 仅由安装器在旧后台退出后调用。若中途失败，保留整份备份供下次重试。
pub fn restore_legacy() -> Result<()> {
    ensure!(unsafe { libc::geteuid() } == 0, "恢复旧版 DNS 需要系统后台");
    let backups: BTreeMap<String, Backup> = match fs::read(STATE) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for (id, backup) in backups {
        if let Some(name) = service_name(&id)?
            && let Some(original) = backup.restore_to(&read_dns(&name)?)
        {
            write_dns(&name, original)?;
        }
    }
    fs::remove_file(STATE)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_legacy_dns_only_if_the_recorded_service_still_uses_the_placeholder() {
        let placeholder = vec![LEGACY_PLACEHOLDER.to_owned()];
        let manual = vec!["9.9.9.9".to_owned()];
        for original in [vec![], vec!["8.8.8.8".to_owned()], placeholder.clone()] {
            let backup: Backup = serde_json::from_value(serde_json::json!({
                "original": original, "applied": true
            }))
            .unwrap();
            assert_eq!(backup.restore_to(&manual), None);
            assert_eq!(backup.restore_to(&[]), None);
            assert_eq!(
                backup.restore_to(&placeholder),
                (original != placeholder).then_some(original.as_slice())
            );
        }
    }
}
