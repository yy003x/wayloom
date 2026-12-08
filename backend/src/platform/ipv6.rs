use super::{dns, macos::output};
use anyhow::{Result, ensure};
use std::{net::Ipv6Addr, process::Command};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Uplink {
    pub interface: String,
    pub index: u32,
    id: String,
    router: String,
    signature: Option<String>,
    addresses: Vec<std::net::IpAddr>,
}

impl Uplink {
    pub(super) fn matches(&self, reported: &str) -> bool {
        reported
            .split_once(' ')
            .is_some_and(|(name, index)| name == self.interface && index.parse() == Ok(self.index))
    }

    pub(super) fn from_service(
        family: &str,
        iface: &str,
        index: u32,
        id: &str,
        router: &str,
        service: &str,
    ) -> Option<Self> {
        let mut addresses: Vec<_> = service
            .lines()
            .skip_while(|line| line.trim() != "Addresses : <array> {")
            .skip(1)
            .take_while(|line| line.trim() != "}")
            .filter_map(|line| {
                let (key, value) = line.trim().split_once(" : ")?;
                key.parse::<usize>().ok()?;
                let ip = value.split('%').next()?.parse::<std::net::IpAddr>().ok()?;
                (!ip.is_unspecified()
                    && !ip.is_loopback()
                    && !ip.is_multicast()
                    && match ip {
                        std::net::IpAddr::V4(v) => family == "IPv4" && !v.is_link_local(),
                        std::net::IpAddr::V6(v) => family == "IPv6" && !v.is_unicast_link_local(),
                    })
                .then_some(ip)
            })
            .collect();
        if addresses.is_empty() || index == 0 || router.is_empty() {
            return None;
        }
        addresses.sort_unstable();
        Some(Self {
            interface: iface.into(),
            index,
            id: id.into(),
            router: router.into(),
            addresses,
            signature: dns::field(service, "NetworkSignature").map(str::to_owned),
        })
    }
}

pub(super) fn matches_default(uplinks: &[Uplink], reported: Option<&str>, legacy: bool) -> bool {
    // Darwin 上的 sing-box 按 IPv4 默认路由选网卡。两族主服务不同要以 IPv4 为准。
    // 纯 IPv6 网络没有这条 IPv4 回执，仍通过物理 IPv6 出口和 TUN 路由判断就绪。
    uplinks
        .iter()
        .find(|link| link.addresses.iter().any(std::net::IpAddr::is_ipv4))
        .map_or(!uplinks.is_empty(), |link| {
            reported.map_or(legacy, |iface| link.matches(iface))
        })
}

pub(crate) fn primary_physical_interface() -> Result<String> {
    physical_uplinks()?
        .into_iter()
        .next()
        .map(|uplink| uplink.interface)
        .ok_or_else(|| anyhow::anyhow!("未找到可用的物理出口网卡"))
}

pub(super) fn physical_uplinks() -> Result<Vec<Uplink>> {
    let mut uplinks = Vec::new();
    for family in ["IPv4", "IPv6"] {
        let global = dns::dictionary(&format!("State:/Network/Global/{family}"))?;
        if let Some(iface) = dns::field(&global, "PrimaryInterface")
            && !iface.starts_with("utun")
            && iface != "lo0"
            && let Some(id) = dns::field(&global, "PrimaryService")
        {
            // 两张网卡可以同时在线。只采信系统主服务，等待 DHCP 给出地址和默认网关。
            let service = dns::dictionary(&format!("State:/Network/Service/{id}/{family}"))?;
            let name = std::ffi::CString::new(iface)?;
            let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
            if let Some(router) =
                dns::field(&global, "Router").or_else(|| dns::field(&service, "Router"))
                && let Some(uplink) =
                    Uplink::from_service(family, iface, index, id, router, &service)
            {
                uplinks.push(uplink);
            }
        }
    }
    Ok(uplinks)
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
    fn waits_for_the_primary_service_address_and_gateway() {
        let service = "Addresses : <array> {\n 0 : 192.0.2.9\n}\nSubnetMasks : <array> {\n 0 : 255.255.255.0\n}";
        let read = |router: &str, details: &str| {
            Uplink::from_service("IPv4", "en0", 8, "service", router, details)
        };
        let current = read("192.0.2.1", service).unwrap();
        assert!(current.matches("en0 8"));
        assert!(!current.matches("en8 15"));
        assert!(read("", service).is_none());
        assert!(read("192.0.2.1", service.split_once("SubnetMasks").unwrap().1).is_none());
        assert!(read("192.0.2.1", &service.replace("192.0.2.9", "169.254.0.1")).is_none());
        let v6 = Uplink::from_service(
            "IPv6",
            "en8",
            15,
            "wired",
            "fe80::1%en8",
            "Addresses : <array> {\n 0 : 2001:db8::1\n}",
        )
        .unwrap();
        assert!(matches_default(std::slice::from_ref(&v6), None, false));
        assert!(!matches_default(&[], None, false));
        assert!(!matches_default(&[], Some("en8 15"), true));
        let split = [current.clone(), v6];
        assert!(!matches_default(&split, Some("en8 15"), false));
        assert!(matches_default(&split, Some("en0 8"), false));
        assert_ne!(Some(current), read("192.0.2.2", service));
    }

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
