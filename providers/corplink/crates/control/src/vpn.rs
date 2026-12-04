//! 由服务端下发的建连信息生成隧道配置：地址、路由、DNS、Central 映射与外层协议。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::{bail, Context, Result};
use feilian_centralnat::{Config as CentralConfig, Mapping};
use ipnetwork::IpNetwork;
use serde::Deserialize;

use crate::config::{Config, RouteMode};

/// 节点列表中的一项。
#[derive(Deserialize, Clone, Debug)]
pub struct Node {
    pub ip: String,
    pub api_port: u16,
    pub vpn_port: u16,
    /// 1：TCP，2：UDP。
    pub protocol_mode: i64,
    #[serde(default)]
    pub en_name: String,
}

#[derive(Deserialize, Debug, Default)]
pub struct CentralMapping {
    #[serde(default, deserialize_with = "optional_list")]
    pub ips: Vec<String>,
    #[serde(default)]
    pub nat_ip: String,
}

#[derive(Deserialize, Debug, Default)]
#[serde(default)]
pub struct PeerSetting {
    pub vpn_mtu: u32,
    pub vpn_dns: String,
    pub vpn_route_full: Vec<String>,
    pub vpn_route_split: Vec<String>,
    pub v6_route_full: Option<Vec<String>>,
    pub v6_route_split: Option<Vec<String>>,
    #[serde(deserialize_with = "optional_list")]
    pub ip_nats: Vec<CentralMapping>,
}

// 未配置 Central 映射时网关可下发 null；非空但格式错误的映射仍应报错。
fn optional_list<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(de)?.unwrap_or_default())
}

/// 建连接口返回的对端信息。
#[derive(Deserialize, Debug)]
pub struct PeerInfo {
    pub ip: String,
    #[serde(default)]
    pub ipv6: String,
    pub ip_mask: String,
    pub public_key: String,
    #[serde(default)]
    pub setting: PeerSetting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Udp,
    Tcp,
}

/// 隧道所需的全部配置。
#[derive(Debug)]
pub struct Vpn {
    pub v4: Ipv4Addr,
    pub prefix: u8,
    pub v6: Option<Ipv6Addr>,
    pub mtu: u16,
    pub peer_key: [u8; 32],
    pub endpoint: SocketAddr,
    /// SOCKS 可达的目标。
    pub routes: Vec<IpNetwork>,
    /// WireGuard AllowedIPs：目标路由加上仅用于传输的 NatIP。
    pub allowed_ips: Vec<IpNetwork>,
    pub dns: Vec<IpAddr>,
    pub protocol: Protocol,
    pub central: CentralConfig,
}

/// 解析路由；没有前缀长度时视为主机路由，无效条目记录后忽略。
fn network(raw: &str) -> Option<IpNetwork> {
    let raw = raw.trim();
    let parsed = if raw.contains('/') { raw.parse().ok() } else { raw.parse::<IpAddr>().ok().map(IpNetwork::from) };
    // 内核路由要求去掉主机位。
    let parsed = parsed.and_then(|n: IpNetwork| IpNetwork::new(n.network(), n.prefix()).ok());
    if parsed.is_none() {
        log::warn!("忽略无效的路由 {raw:?}");
    }
    parsed
}

fn push_unique(list: &mut Vec<IpNetwork>, n: IpNetwork) {
    if !list.contains(&n) {
        list.push(n);
    }
}

/// CIDR 的交集只有三种情况：无交集、左侧或右侧中更窄的网段。
fn intersection(a: IpNetwork, b: IpNetwork) -> Option<IpNetwork> {
    if a.contains(b.network()) && a.prefix() <= b.prefix() {
        Some(b)
    } else if b.contains(a.network()) && b.prefix() <= a.prefix() {
        Some(a)
    } else {
        None
    }
}

fn subtract(a: IpNetwork, denied: IpNetwork, out: &mut Vec<IpNetwork>) {
    let Some(overlap) = intersection(a, denied) else {
        push_unique(out, a);
        return;
    };
    if overlap == a {
        return;
    }
    let bits = a.prefix() + 1;
    let (left, right) = match a {
        IpNetwork::V4(n) => {
            let base = u32::from(n.network());
            (IpAddr::V4(base.into()), IpAddr::V4((base | (1 << (32 - bits))).into()))
        }
        IpNetwork::V6(n) => {
            let base = u128::from(n.network());
            (IpAddr::V6(base.into()), IpAddr::V6((base | (1 << (128 - bits))).into()))
        }
    };
    for ip in [left, right] {
        subtract(IpNetwork::new(ip, bits).expect("拆分后的前缀有效"), denied, out);
    }
}

fn filter_routes(routes: &[IpNetwork], allowed: Option<&[IpNetwork]>, denied: &[IpNetwork]) -> Vec<IpNetwork> {
    let mut result = Vec::new();
    for &route in routes {
        match allowed {
            None => push_unique(&mut result, route),
            Some(allowed) => {
                for &allow in allowed {
                    if let Some(n) = intersection(route, allow) {
                        push_unique(&mut result, n);
                    }
                }
            }
        }
    }
    for &deny in denied {
        let previous = std::mem::take(&mut result);
        for route in previous {
            subtract(route, deny, &mut result);
        }
    }
    result
}

/// 先扩展路由，再应用允许/拒绝列表；Central 映射必须遵守同一目标策略。
pub async fn apply_policy(vpn: &mut Vpn, conf: &Config) -> Result<()> {
    for raw in conf.vpn_additional_routes.iter().flatten() {
        if let Some(n) = network(raw).filter(|n| n.is_ipv4() || vpn.v6.is_some()) {
            push_unique(&mut vpn.routes, n);
        }
    }
    for domain in conf.vpn_additional_domains.iter().flatten() {
        match tokio::time::timeout(std::time::Duration::from_secs(5), tokio::net::lookup_host((domain.trim(), 0))).await {
            Ok(Ok(addresses)) => {
                for addr in addresses.filter(|a| a.is_ipv4() || vpn.v6.is_some()) {
                    push_unique(&mut vpn.routes, IpNetwork::from(addr.ip()));
                }
            }
            _ => log::warn!("附加 VPN 域名解析失败，忽略本条配置"),
        }
    }
    let allowed = conf.vpn_allowed_routes.as_ref().map(|rs| rs.iter().filter_map(|r| network(r)).collect::<Vec<_>>());
    let mut denied: Vec<_> = conf.vpn_disallowed_routes.iter().flatten().filter_map(|r| network(r)).collect();
    // 保持 main 的目标策略：网关端点不是 SOCKS 的隧道目标。
    denied.push(IpNetwork::from(vpn.endpoint.ip()));
    vpn.routes = filter_routes(&vpn.routes, allowed.as_deref(), &denied);
    for mapping in &mut vpn.central.mappings {
        let routes: Vec<_> = mapping.ips.iter().filter_map(|r| network(r)).collect();
        mapping.ips = filter_routes(&routes, Some(&vpn.routes), &[]).iter().map(ToString::to_string).collect();
    }
    vpn.central.mappings.retain(|m| !m.ips.is_empty());
    vpn.central.allowed_ips = vpn.routes.iter().map(ToString::to_string).collect();
    vpn.allowed_ips = vpn.routes.clone();
    for mapping in &vpn.central.mappings {
        push_unique(&mut vpn.allowed_ips, IpNetwork::from(mapping.nat_ip.parse::<IpAddr>()?));
    }
    Ok(())
}

/// 选择外层协议：`force_protocol` 优先，否则跟随节点的 `protocol_mode`。
pub fn protocol(node: &Node, force: Option<&str>) -> Protocol {
    match force.map(str::to_ascii_lowercase).as_deref() {
        Some("udp") => Protocol::Udp,
        Some("tcp") => Protocol::Tcp,
        _ if node.protocol_mode == 1 => Protocol::Tcp,
        _ => Protocol::Udp,
    }
}

pub fn build(peer: PeerInfo, peer_key: [u8; 32], endpoint: SocketAddr, mode: RouteMode, protocol: Protocol) -> Result<Vpn> {
    let v4: Ipv4Addr = peer.ip.parse().with_context(|| format!("无效的隧道地址 {:?}", peer.ip))?;
    let prefix: u8 = peer.ip_mask.trim().parse().with_context(|| format!("无效的掩码 {:?}", peer.ip_mask))?;
    if prefix > 32 {
        bail!("无效的 IPv4 前缀长度 {prefix}");
    }
    let v6: Option<Ipv6Addr> = match peer.ipv6.trim() {
        "" => None,
        a => Some(a.parse().with_context(|| format!("无效的隧道 IPv6 地址 {a:?}"))?),
    };
    let Ok(mtu) = u16::try_from(peer.setting.vpn_mtu) else { bail!("无效的 MTU {}", peer.setting.vpn_mtu) };
    let s = peer.setting;
    let (v4_routes, v6_routes) = match mode {
        RouteMode::Full => (s.vpn_route_full, s.v6_route_full.unwrap_or_default()),
        RouteMode::Split => (s.vpn_route_split, s.v6_route_split.unwrap_or_default()),
    };
    let mut routes = Vec::new();
    for n in v4_routes.iter().filter_map(|r| network(r)) {
        push_unique(&mut routes, n);
    }
    if v6.is_some() {
        for n in v6_routes.iter().filter_map(|r| network(r)) {
            push_unique(&mut routes, n);
        }
    }
    if mode == RouteMode::Full && routes.is_empty() {
        bail!("服务端没有下发可用的全隧道路由");
    }
    // Central 资源独立于基础路由，同样通过 SOCKS 可达。
    let mut mappings = Vec::new();
    for m in s.ip_nats.into_iter().filter(|m| !m.ips.is_empty()) {
        let nat: Ipv4Addr = m.nat_ip.parse().with_context(|| format!("Central NatIP 必须是 IPv4：{:?}", m.nat_ip))?;
        let mut ips = Vec::new();
        for raw in &m.ips {
            match network(raw) {
                Some(n @ IpNetwork::V4(_)) => {
                    push_unique(&mut routes, n);
                    ips.push(n.to_string());
                }
                _ => bail!("不支持或无效的 Central 路由 {raw:?}"),
            }
        }
        mappings.push(Mapping { ips, nat_ip: nat.to_string() });
    }
    if routes.is_empty() {
        bail!("服务端没有下发可用的 {mode:?} 路由");
    }
    let mut allowed_ips = routes.clone();
    for m in &mappings {
        push_unique(&mut allowed_ips, IpNetwork::from(m.nat_ip.parse::<IpAddr>().expect("validated above")));
    }
    let dns = s.vpn_dns.split(',').filter_map(|d| d.split('/').next()?.trim().parse().ok()).collect();
    log::info!(
        "隧道地址 {v4}/{prefix}，MTU {mtu}，{mode:?} 路由 {} 条，Central 映射 {} 组",
        routes.len(),
        mappings.len()
    );
    Ok(Vpn {
        v4,
        prefix,
        v6,
        mtu,
        peer_key,
        endpoint,
        central: CentralConfig { mappings, allowed_ips: routes.iter().map(ToString::to_string).collect() },
        routes,
        allowed_ips,
        dns,
        protocol,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(json: serde_json::Value) -> PeerInfo {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn accepts_null_lists_in_optional_central_settings() {
        let setting: PeerSetting = serde_json::from_str(r#"{"ip_nats":null}"#).unwrap();
        assert!(setting.ip_nats.is_empty());
        let mapping: CentralMapping = serde_json::from_str(r#"{"ips":null}"#).unwrap();
        assert!(mapping.ips.is_empty());
        assert!(serde_json::from_str::<PeerSetting>(r#"{"ip_nats":"invalid"}"#).is_err());
    }

    fn sample() -> PeerInfo {
        peer(serde_json::json!({
            "ip": "100.64.0.2", "ipv6": "", "ip_mask": "19", "public_key": "x",
            "setting": {
                "vpn_mtu": 1400, "vpn_dns": "198.18.0.2, 198.18.0.3/32",
                "vpn_route_full": ["0.0.0.0/0"],
                "vpn_route_split": ["198.18.0.0/16", "203.0.113.4", "bad", "198.18.2.3/16"],
                "v6_route_split": ["fd00::/8"],
                "ip_nats": [{"ips": ["198.19.0.0/16"], "nat_ip": "169.254.42.1"}, {"ips": [], "nat_ip": "dns-only"}]
            }
        }))
    }

    fn node(mode: i64) -> Node {
        Node { ip: "203.0.113.7".into(), api_port: 443, vpn_port: 7245, protocol_mode: mode, en_name: "Cloud VPN".into() }
    }

    #[test]
    fn split_routes_central_and_dns() {
        let v = build(sample(), [2; 32], "203.0.113.7:7245".parse().unwrap(), RouteMode::Split, Protocol::Udp).unwrap();
        assert_eq!((v.v4, v.prefix, v.mtu, v.v6), (Ipv4Addr::new(100, 64, 0, 2), 19, 1400, None));
        let routes: Vec<String> = v.routes.iter().map(ToString::to_string).collect();
        // 无效与重复条目被忽略；没有 IPv6 地址时不加 IPv6 路由；Central 网段加入路由。
        assert_eq!(routes, ["198.18.0.0/16", "203.0.113.4/32", "198.19.0.0/16"]);
        assert_eq!(v.allowed_ips.last().unwrap().to_string(), "169.254.42.1/32");
        assert_eq!(v.central.mappings.len(), 1);
        assert_eq!(v.central.allowed_ips, routes);
        assert_eq!(v.dns, vec!["198.18.0.2".parse::<IpAddr>().unwrap(), "198.18.0.3".parse().unwrap()]);
    }

    #[test]
    fn full_mode_and_ipv6() {
        let mut p = sample();
        p.ipv6 = "fd00::2".into();
        p.setting.v6_route_full = Some(vec!["::/0".into()]);
        let v = build(p, [2; 32], "203.0.113.7:7245".parse().unwrap(), RouteMode::Full, Protocol::Tcp).unwrap();
        let routes: Vec<String> = v.routes.iter().map(ToString::to_string).collect();
        assert_eq!(routes, ["0.0.0.0/0", "::/0", "198.19.0.0/16"]);
        assert_eq!(v.v6, Some("fd00::2".parse().unwrap()));
    }

    #[test]
    fn refuses_empty_routes_and_bad_central() {
        let mut p = sample();
        p.setting.vpn_route_full.clear();
        p.setting.ip_nats.clear();
        assert!(build(p, [0; 32], "1.2.3.4:1".parse().unwrap(), RouteMode::Full, Protocol::Udp).is_err());
        let mut p = sample();
        p.setting.ip_nats[0].ips = vec!["fd00::/8".into()];
        assert!(build(p, [0; 32], "1.2.3.4:1".parse().unwrap(), RouteMode::Split, Protocol::Udp).is_err());
    }

    #[test]
    fn protocol_follows_server_unless_forced() {
        assert_eq!(protocol(&node(1), None), Protocol::Tcp);
        assert_eq!(protocol(&node(2), None), Protocol::Udp);
        assert_eq!(protocol(&node(1), Some("UDP")), Protocol::Udp);
        assert_eq!(protocol(&node(2), Some("tcp")), Protocol::Tcp);
    }

    #[test]
    fn filters_intersect_and_subtract_both_address_families() {
        let parse = |s: &str| s.parse::<IpNetwork>().unwrap();
        let routes = [parse("198.18.0.0/15"), parse("fd00::/8")];
        let allowed = [parse("198.18.0.0/16"), parse("fd00::/16")];
        let denied = [parse("198.18.128.0/17"), parse("fd00:8000::/17")];
        assert_eq!(filter_routes(&routes, Some(&allowed), &denied), vec![parse("198.18.0.0/17"), parse("fd00::/17")]);
        assert!(filter_routes(&routes, Some(&[]), &[]).is_empty());
        assert_eq!(filter_routes(&routes, None, &[parse("0.0.0.0/0")]), vec![parse("fd00::/8")]);
    }

    #[tokio::test]
    async fn policy_applies_to_added_routes_domains_and_central_transport() {
        let mut vpn = build(sample(), [2; 32], "203.0.113.7:7245".parse().unwrap(), RouteMode::Split, Protocol::Udp).unwrap();
        let conf: Config = serde_json::from_value(serde_json::json!({
            "company_name": "test", "vpn_additional_routes": ["192.0.2.0/24", "fd00::/8"],
            "vpn_additional_domains": ["127.0.0.1"],
            "vpn_allowed_routes": ["192.0.2.0/25", "198.19.0.0/17", "127.0.0.1/32"],
            "vpn_disallowed_routes": ["198.19.64.0/18"]
        })).unwrap();
        apply_policy(&mut vpn, &conf).await.unwrap();
        let permits = |addr: &str| vpn.routes.iter().any(|n| n.contains(addr.parse().unwrap()));
        assert!(permits("192.0.2.1") && permits("127.0.0.1") && permits("198.19.0.1"));
        assert!(!permits("192.0.2.200") && !permits("198.19.64.1") && !permits("198.18.0.1"));
        assert!(!permits("169.254.42.1"));
        assert_eq!(vpn.central.mappings[0].ips, ["198.19.0.0/18"]);
        assert!(vpn.allowed_ips.contains(&"169.254.42.1/32".parse().unwrap()));
        let conf: Config = serde_json::from_value(serde_json::json!({"company_name": "test", "vpn_allowed_routes": []})).unwrap();
        apply_policy(&mut vpn, &conf).await.unwrap();
        assert!(vpn.routes.is_empty() && vpn.allowed_ips.is_empty() && vpn.central.mappings.is_empty());
    }
}
