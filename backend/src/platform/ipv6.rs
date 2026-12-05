use super::{dns, macos::output};
use anyhow::{Result, ensure};
use std::{net::Ipv6Addr, process::Command};

pub(super) fn network_identity() -> Result<Vec<String>> {
    let mut identity = Vec::new();
    for family in ["IPv4", "IPv6"] {
        let global = dns::dictionary(&format!("State:/Network/Global/{family}"))?;
        if let Some(iface) = dns::field(&global, "PrimaryInterface")
            && !iface.starts_with("utun")
            && iface != "lo0"
            && let Some(id) = dns::field(&global, "PrimaryService")
        {
            let service = dns::dictionary(&format!("State:/Network/Service/{id}/{family}"))?;
            identity.extend([family, iface, id].map(str::to_owned));
            for key in ["Router", "NetworkSignature"] {
                identity.push(dns::field(&service, key).unwrap_or_default().to_owned());
            }
            // 同一网卡换网也可能沿用服务 UUID，仅采集物理网络的地址，不包含 utun 和代理设置。
            identity.extend(
                service
                    .lines()
                    .filter_map(|l| l.split_once(" : ")?.1.parse::<std::net::IpAddr>().ok())
                    .map(|ip| ip.to_string()),
            );
        }
    }
    Ok(identity)
}

// 使用 macOS 为 IPv6 选择的真实出口。TUN 自身的 ULA、其他 utun 的默认路由和
// 仅有链路本地地址的 Wi-Fi 都不能证明直连的公网 IPv6 有出路。
pub(crate) fn available() -> Result<bool> {
    let v6 = dns::dictionary("State:/Network/Global/IPv6")?;
    let physical = |name: &&str| !name.starts_with("utun") && *name != "lo0";
    let v4;
    let interface = if let Some(name) = dns::field(&v6, "PrimaryInterface").filter(physical) {
        name
    } else {
        // TUN 已加载时 IPv6 主服务可能为空或指向虚拟网卡，仍要检查底层出口。
        v4 = dns::dictionary("State:/Network/Global/IPv4")?;
        let Some(name) = dns::field(&v4, "PrimaryInterface").filter(physical) else {
            return Ok(false);
        };
        name
    };
    ensure!(
        interface.starts_with(|c: char| c.is_ascii_alphabetic())
            && interface
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "无法识别 IPv6 出口网卡"
    );
    let addresses = output(Command::new("/sbin/ifconfig").arg(interface))?;
    let routes = output(Command::new("/usr/sbin/netstat").args(["-rnW", "-f", "inet6"]))?;
    Ok(has_uplink(interface, &addresses, &routes))
}

fn has_uplink(interface: &str, addresses: &str, routes: &str) -> bool {
    let source = addresses.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next() == Some("inet6")
            && fields
                .next()
                .and_then(|addr| addr.split('%').next()?.parse::<Ipv6Addr>().ok())
                .is_some_and(|ip| {
                    !ip.is_unicast_link_local()
                        && !ip.is_unspecified()
                        && !ip.is_loopback()
                        && !ip.is_multicast()
                        && ip.to_ipv4_mapped().is_none()
                })
            && !fields.any(|f| matches!(f, "tentative" | "duplicated" | "detached" | "deprecated"))
    });
    source
        && routes.lines().any(|line| {
            let mut cols = line.split_whitespace();
            matches!(cols.next(), Some("default" | "::/0" | "2000::/3"))
                && cols.next().is_some()
                && cols
                    .next()
                    .is_some_and(|flags| flags.contains('U') && !flags.contains(['R', 'B']))
                && cols.next() == Some(interface)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_an_address_and_a_public_route_on_the_selected_interface() {
        let full = "  inet6 2001:db8::42 prefixlen 64";
        let ula = "  inet6 fd00::42 prefixlen 64";
        let physical = "default fe80::1%en0 UGcg en0";
        let tunnel = "2000::/3 fd12:3456:789a::1 UGSc utun7";
        assert!(has_uplink("en0", full, physical));
        assert!(has_uplink("en0", ula, physical));
        assert!(!has_uplink("en0", full, tunnel));
        assert!(!has_uplink("en8", full, physical));
        assert!(!has_uplink(
            "en0",
            "inet6 fe80::1%en0 prefixlen 64",
            physical
        ));
        assert!(!has_uplink("en0", &format!("{full} tentative"), physical));
        assert!(!has_uplink("en0", full, "default ::1 UBR en0"));
    }
}
