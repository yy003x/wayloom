mod direct_dns;
mod lan;
mod lookup;
mod rule_lists;
mod services;
pub use rule_lists::RuleLists;
pub(crate) use services::resolve_service_id;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::IpAddr;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DEFAULT_PROFILE: &str = include_str!("../../config/sing-box/profile.default.json");
pub(crate) const DEFAULT_PUBLIC_URL: &str = "https://www.apple.com/robots.txt";
#[cfg(test)]
pub(crate) static PUBLISHED_SERVICE_RULES: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| {
        let pack = crate::rule_data::Pack::verify(&crate::rule_data::test_pack()).unwrap();
        serde_json::to_string(&pack.rules).unwrap()
    });
pub(crate) const TUN_V4: &str = "172.30.254.1";
pub(crate) const TUN_V6: &str = "fd12:3456:789a::1";
pub(crate) const SELECTOR_DNS: &str = "wayloom:selector:";
pub(crate) const DIRECT_RETRY: &str = "direct:retry";
// macOS 的独立测速进程必须按物理网卡向系统解析域名。Go 解析器可能读到 TUN 的 Fake-IP。
pub(crate) const PROBE_DNS_PREFER_GO: bool = !cfg!(target_os = "macos");
const REAL_IP_DOMAINS: &str = "wayloom:real-ip-domains";
const MAX_GROUP_DEPTH: usize = 32;
const LAN_CIDRS: [&str; 8] = [
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "RoutingMode::is_rule")]
    pub mode: RoutingMode,
    pub tun: bool,
    pub system_proxy: bool,
    pub mixed_port: u16,
    pub api_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<DnsUpstream>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_probe_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub real_ip_domains: Vec<String>,
    #[serde(default)]
    pub tun_checks: TunChecks,
    pub nodes: Vec<Node>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    #[serde(default, deserialize_with = "services::read_pins", skip_serializing_if = "Option::is_none")]
    pub service_groups: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) service_policy: Option<ServicePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_rules: Option<Vec<Rule>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rule_pack: Option<crate::rule_data::Selection>,
    #[serde(flatten)]
    pub routes: RuleLists,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<crate::imports::Subscription>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
    #[serde(rename = "final")]
    pub fallback: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServicePolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) address_lookup: Option<String>,
    // 之前继承的出口可能是 selected 或含飞连的个人组，不能作为新的服务选项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preserved_outlet: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoutingMode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl RoutingMode {
    pub fn is_rule(&self) -> bool {
        *self == Self::Rule
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TunChecks {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overseas_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domestic_url: Option<String>,
    pub public_url: String,
}

impl TunChecks {
    pub(crate) fn required_targets(
        &self,
        mode: RoutingMode,
    ) -> impl Iterator<Item = (&'static str, &str)> {
        self.targets(mode).filter(|(label, _)| {
            let key = match *label {
                "公司内网" => "company",
                "国外" => "overseas",
                "国内" => "domestic",
                _ => "public",
            };
            self.required.iter().any(|s| s == key)
        })
    }
    pub(crate) fn targets(&self, mode: RoutingMode) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("公司内网", self.company_url.as_deref()),
            ("国外", self.overseas_url.as_deref()),
            ("国内", self.domestic_url.as_deref()),
        ]
        .into_iter()
        .filter(move |_| mode.is_rule())
        .filter_map(|(label, url)| Some((label, url?)))
        .chain([("其他", self.public_url.as_str())])
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum DnsUpstream {
    Local {},
    Udp { server: IpAddr },
    Https { server: IpAddr },
}

impl Default for TunChecks {
    fn default() -> Self {
        Self {
            required: Vec::new(),
            company_url: None,
            overseas_url: None,
            domestic_url: None,
            public_url: DEFAULT_PUBLIC_URL.into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub tag: String,
    #[serde(default, skip_serializing_if = "crate::protocol::Protocol::is_socks")]
    pub protocol: crate::protocol::Protocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<crate::protocol::Options>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub server: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub tag: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub outbounds: Vec<String>,
    pub selected: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_test: Option<UrlTest>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UrlTest {
    pub url: String,
    pub interval: u32,
    pub tolerance: u16,
}

pub(crate) fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl Node {
    pub(crate) fn uses_loopback(&self) -> bool {
        self.server == "localhost"
            || self
                .server
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    pub(crate) fn is_corplink(&self) -> bool {
        self.protocol.is_socks()
            && (self.tag == "corplink"
                || self
                    .tag
                    .strip_prefix("wayloom-corplink-")
                    .is_some_and(|s| s.parse::<usize>().is_ok()))
            && self.port == 1080
            && matches!(self.server.as_str(), "127.0.0.1" | "localhost" | "::1")
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corplink_rules_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_resolve: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain_suffix: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain_keyword: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ip_cidr: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_set: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub outbound: String,
}

impl Rule {
    fn has_conditions(&self) -> bool {
        !self.domain.is_empty()
            || !self.domain_suffix.is_empty()
            || !self.domain_keyword.is_empty()
            || !self.ip_cidr.is_empty()
            || !self.rule_set.is_empty()
            || self.network.is_some()
    }

    fn validate_conditions(&self, priority: usize) -> Result<()> {
        ensure!(
            self.has_conditions(),
            "第 {priority} 条分流规则缺少匹配条件"
        );
        ensure!(
            matches!(self.network.as_deref(), None | Some("tcp" | "udp")),
            "第 {priority} 条规则的网络需要 tcp 或 udp"
        );
        for tag in &self.rule_set {
            let code = tag
                .strip_prefix("geosite-")
                .or_else(|| tag.strip_prefix("geoip-"))
                .unwrap_or_default();
            ensure!(
                !code.is_empty()
                    && code.len() <= 80
                    && code.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b"-_!@".contains(&b)),
                "第 {priority} 条规则的规则集名称无效"
            );
        }
        ensure!(
            self.domain
                .iter()
                .chain(&self.domain_suffix)
                .all(|d| domain(d.trim_start_matches('.'))),
            "第 {priority} 条规则的分流域名无效"
        );
        ensure!(
            self.ip_cidr
                .iter()
                .all(|c| c.parse::<ipnet::IpNet>().is_ok()),
            "第 {priority} 条规则的 IP 网段无效"
        );
        ensure!(
            self.domain_keyword.iter().all(|s| !s.is_empty()
                && s.len() <= 253
                && !s.chars().any(|c| c.is_control() || c.is_whitespace())),
            "第 {priority} 条规则的域名关键词无效"
        );
        Ok(())
    }

    pub(crate) fn lan_addresses() -> Self {
        Self {
            label: "局域网".into(),
            ip_cidr: LAN_CIDRS.map(String::from).into(),
            outbound: "direct".into(),
            ..Self::default()
        }
    }
    fn is_lan_template(&self) -> bool {
        // 可视化编辑器可以省略或显式保存 route，分类名可由用户编辑。
        self.no_resolve.is_none()
            && self.outbound == "direct"
            && self.action.as_deref().unwrap_or("route") == "route"
            && self.network.is_none()
            && self.domain.is_empty()
            && self.domain_keyword.is_empty()
            && self.domain_suffix.is_empty()
            && self.rule_set.is_empty()
            && self.ip_cidr.len() == LAN_CIDRS.len()
            && LAN_CIDRS
                .iter()
                .all(|cidr| self.ip_cidr.iter().any(|s| s == cidr))
    }
    pub(crate) fn has_address_condition(&self) -> bool {
        !self.ip_cidr.is_empty() || self.rule_set.iter().any(|s| s.starts_with("geoip-"))
    }
    fn domain_match(&self) -> Option<Value> {
        let sites: Vec<_> = self
            .rule_set
            .iter()
            .filter(|s| s.starts_with("geosite-"))
            .collect();
        let mut fields = serde_json::Map::new();
        if !self.domain.is_empty() {
            fields.insert("domain".into(), json!(self.domain));
        }
        if !self.domain_suffix.is_empty() {
            fields.insert("domain_suffix".into(), json!(self.domain_suffix));
        }
        if !self.domain_keyword.is_empty() {
            fields.insert("domain_keyword".into(), json!(self.domain_keyword));
        }
        if !sites.is_empty() {
            fields.insert("rule_set".into(), json!(sites));
        }
        (!fields.is_empty()).then_some(Value::Object(fields))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub profile: Profile,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub passwords: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub password_revisions: BTreeMap<String, String>,
}

#[cfg(not(windows))]
impl Snapshot {
    pub(crate) fn tun_source(&self) -> Self {
        let mut source = self.clone();
        // 订阅地址和默认出口的来源只在用户侧刷新订阅时使用，不改变后台快照协议。
        if let Some(subscription) = &mut source.profile.subscription {
            subscription.url = None;
            subscription.local_fallback = false;
        }
        source
    }

    pub(crate) fn tun_kernel(&self) -> Self {
        // 系统代理租约独立于内核配置，切换这个开关无需替换 TUN。
        let mut kernel = self.tun_source();
        kernel.profile.system_proxy = false;
        kernel
    }
}

pub(crate) fn domain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn real_ip_domain(pattern: &str) -> (&str, &str) {
    let (field, name) = match pattern.strip_prefix("+.") {
        Some(suffix) => ("domain_suffix", suffix),
        None => ("domain", pattern),
    };
    (field, name.strip_suffix('.').unwrap_or(name))
}

impl Profile {
    fn active_rules(&self) -> impl Iterator<Item = &Rule> {
        self.routes.ordered().filter(|_| self.mode.is_rule())
    }

    // 在展开服务出口之后调用，保证 TUN 传输和内核渲染采用同一组规则。
    pub(crate) fn uses_local_rule_sets(&self) -> bool {
        self.active_rules().flat_map(|rule| &rule.rule_set)
            .any(|tag| crate::rule_data::is_local(tag))
    }

    pub(crate) fn rule_lookup_outlet(&self) -> &str {
        self.service_policy.as_ref().and_then(|policy| policy.address_lookup.as_deref()).unwrap_or(&self.fallback)
    }

    pub(crate) fn address_lookup_outlet(&self) -> &str {
        if self.mode.is_rule() { self.rule_lookup_outlet() } else { self.effective_fallback() }
    }

    pub(crate) fn rule_uses_shared_outlet(&self, original_fallback: &str) -> bool {
        // Other 可覆盖转发兜底，前置地址规则的 DNS 仍沿用原始兜底。
        original_fallback == "selected"
            || self.fallback == "selected"
            || self.routes.ordered().any(|r| r.outbound == "selected")
    }

    pub(crate) fn has_corplink_tun_bypass(&self) -> bool {
        self.tun && self.nodes.iter().any(Node::is_corplink)
    }

    pub(crate) fn effective_fallback(&self) -> &str {
        match self.mode {
            RoutingMode::Rule => &self.fallback,
            RoutingMode::Global => self.default_selection(),
            RoutingMode::Direct => "direct",
        }
    }
    pub(crate) fn default_selection(&self) -> &str {
        if self.service_groups.is_some() {
            return self
                .selected
                .as_deref()
                .or_else(|| self.groups.first().map(|g| g.tag.as_str()))
                .or_else(|| {
                    self.nodes
                        .iter()
                        .find(|n| !n.is_corplink())
                        .map(|n| n.tag.as_str())
                })
                .unwrap_or("direct");
        }
        self.selected
            .as_deref()
            .unwrap_or(match self.groups.as_slice() {
                [group] => &group.tag,
                [] if self.nodes.len() == 1 => &self.nodes[0].tag,
                _ => "direct",
            })
    }

    fn remote_outbound(&self, outbound: &str) -> bool {
        let mut tag = if outbound == "selected" {
            self.default_selection()
        } else {
            outbound
        };
        while let Some(group) = self.groups.iter().find(|g| g.tag == tag) {
            tag = &group.selected;
        }
        tag != "direct"
    }

    fn switches_dns(&self, tag: &str) -> bool {
        if tag == "selected" {
            return !self.nodes.is_empty();
        }
        let mut pending = vec![tag];
        let mut seen = HashSet::new();
        let (mut direct, mut remote) = (false, false);
        while let Some(next) = pending.pop() {
            if !seen.insert(next) {
                continue;
            }
            if next == "direct" {
                direct = true;
            } else if let Some(g) = self.groups.iter().find(|g| g.tag == next) {
                pending.extend(g.outbounds.iter().map(String::as_str));
            } else {
                remote = true;
            }
            if direct && remote {
                return true;
            }
        }
        false
    }

    pub(crate) fn uses_network_dns(&self) -> bool {
        matches!(self.dns, Some(DnsUpstream::Local {}))
    }

    pub fn dns_upstream(&self) -> Value {
        match &self.dns {
            Some(d) => json!(d),
            None => json!({"type":"udp","server":"223.5.5.5"}),
        }
    }
    pub fn validate(&self) -> Result<()> {
        self.with_services()?.validate_resolved()
    }

    fn validate_resolved(&self) -> Result<()> {
        for name in &self.lan_probe_domains {
            let host = name.strip_suffix('.').unwrap_or(name);
            ensure!(
                domain(host)
                    && host
                        .split('.')
                        .all(|s| !s.is_empty() && !s.starts_with('-') && !s.ends_with('-'))
                    && host.parse::<IpAddr>().is_err(),
                "局域网探测需要完整主机名：{name}"
            );
        }
        for pattern in &self.real_ip_domains {
            let (_, name) = real_ip_domain(pattern);
            ensure!(
                domain(name)
                    && name.split('.').all(|label| {
                        !label.is_empty() && !label.starts_with('-') && !label.ends_with('-')
                    })
                    && name.parse::<IpAddr>().is_err(),
                "真实 IP 域名无效：{pattern}（可填写完整域名或 +.example.com）"
            );
        }
        // 关闭 TUN 和纯 mixed 不执行分流站点验收，但仍校验项目名和已填写的地址。
        let check_sites = self.tun && self.mode.is_rule();
        ensure!(
            self.tun_checks.required.iter().all(|v| match v.as_str() {
                "company" => !check_sites || self.tun_checks.company_url.is_some(),
                "overseas" => !check_sites || self.tun_checks.overseas_url.is_some(),
                "domestic" => !check_sites || self.tun_checks.domestic_url.is_some(),
                "public" => true,
                _ => false,
            }),
            "必测项目需要配置对应的网址"
        );
        for (_, url) in self.tun_checks.targets(RoutingMode::Rule) {
            let authority = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
                .and_then(|s| s.split(['/', '?', '#']).next())
                .unwrap_or_default();
            ensure!(
                !authority.is_empty()
                    && !authority.contains('@')
                    && !url.contains('\\')
                    && !url.chars().any(|c| c.is_whitespace() || c.is_control()),
                "探测需要无凭据的 HTTP(S) URL"
            );
        }
        ensure!(
            self.mixed_port >= 1024 && self.api_port >= 1024 && self.mixed_port != self.api_port,
            "监听端口必须不同且大于 1023"
        );
        let mut tags = HashSet::from(["direct", "selected"]);
        for n in &self.nodes {
            ensure!(valid_tag(&n.tag) && tags.insert(&n.tag), "节点名无效或重复");
            ensure!(
                n.port != 0 && (domain(&n.server) || n.server.parse::<IpAddr>().is_ok()),
                "节点地址无效：{}",
                n.tag
            );
            n.validate_protocol()?;
            ensure!(
                !(matches!(n.server.as_str(), "localhost" | "127.0.0.1" | "::1")
                    && [self.mixed_port, self.api_port].contains(&n.port)),
                "上游指向本服务监听端口"
            );
        }
        for group in &self.groups {
            ensure!(
                valid_tag(&group.tag) && tags.insert(&group.tag),
                "组名无效或重复"
            );
        }
        fn visit<'a>(
            tag: &'a str,
            groups: &BTreeMap<&str, &'a Group>,
            path: &mut HashSet<&'a str>,
            depths: &mut BTreeMap<&'a str, usize>,
        ) -> Result<usize> {
            let Some(group) = groups.get(tag) else {
                return Ok(0);
            };
            if let Some(&depth) = depths.get(tag) {
                ensure!(path.len() + depth <= MAX_GROUP_DEPTH, "出口组 {tag} 嵌套过深");
                return Ok(depth);
            }
            ensure!(
                path.len() < MAX_GROUP_DEPTH && path.insert(tag),
                "出口组 {tag} 存在循环或嵌套过深"
            );
            let mut depth = 1;
            for member in &group.outbounds {
                depth = depth.max(1 + visit(member, groups, path, depths)?);
            }
            path.remove(tag);
            depths.insert(tag, depth);
            Ok(depth)
        }
        let groups = self.groups.iter().map(|g| (g.tag.as_str(), g)).collect();
        let mut depths = BTreeMap::new();
        for group in &self.groups {
            ensure!(
                group.outbounds.contains(&group.selected)
                    && group
                        .outbounds
                        .iter()
                        .all(|tag| tag != "selected" && tags.contains(tag.as_str()))
                    && group.outbounds.iter().collect::<HashSet<_>>().len()
                        == group.outbounds.len(),
                "组 {} 的成员或选中出口无效",
                group.tag
            );
            visit(&group.tag, &groups, &mut HashSet::new(), &mut depths)?;
            if let Some(t) = &group.url_test {
                ensure!(
                    (1..=86400).contains(&t.interval)
                        && (t.url.starts_with("http://") || t.url.starts_with("https://"))
                        && t.url.split_once("://").is_some_and(|(_, s)| s
                            .split(['/', '?', '#'])
                            .next()
                            .is_some_and(|host| !host.is_empty() && !host.contains('@')))
                        && !t
                            .url
                            .chars()
                            .any(|c| c.is_control() || c.is_whitespace() || c == '\\'),
                    "自动测速参数无效"
                );
            }
        }
        ensure!(
            self.default_selection() != "selected"
                && tags.contains(self.default_selection())
                && tags.contains(self.fallback.as_str()),
            "默认或选中出口不存在"
        );
        ensure!(tags.contains(self.rule_lookup_outlet()), "地址规则的 DNS 出口不存在，请在代理策略中重新设置规则默认出口");
        for (index, r) in self.routes.ordered().enumerate() {
            let priority = index + 1;
            ensure!(
                match r.action.as_deref() {
                    None | Some("route") => tags.contains(r.outbound.as_str()),
                    Some("reject") => r.outbound.is_empty(),
                    _ => false,
                },
                "第 {priority} 条规则的动作或出口无效：{}",
                r.outbound
            );
            r.validate_conditions(priority)?;
        }
        Ok(())
    }
}

impl Snapshot {
    #[cfg(not(windows))]
    pub fn render(&self) -> Result<Value> {
        let ipv6 = self.profile.tun && crate::platform::ipv6::available()?;
        self.render_with_tun_ipv6(ipv6)
    }

    #[cfg(not(windows))]
    pub fn render_in(&self, cache_root: &std::path::Path) -> Result<Value> {
        let ipv6 = self.profile.tun && crate::platform::ipv6::available()?;
        self.render_config(
            ipv6,
            Some(cache_root),
            crate::platform::macos::LOOPBACK_DEVICE,
        )
    }

    #[cfg(not(windows))]
    pub(crate) fn render_with_tun_ipv6(&self, ipv6: bool) -> Result<Value> {
        self.render_config(ipv6, None, crate::platform::macos::LOOPBACK_DEVICE)
    }

    pub(crate) fn render_config(
        &self,
        ipv6: bool,
        cache_root: Option<&std::path::Path>,
        loopback: &str,
    ) -> Result<Value> {
        ensure!(
            (32..=128).contains(&self.secret.len())
                && self
                    .secret
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "控制令牌无效"
        );
        let mut config = self.render_network(ipv6, cache_root, loopback, true)?;
        config["experimental"]["clash_api"] = json!({
            "external_controller":format!("127.0.0.1:{}",self.profile.api_port),"secret":self.secret
        });
        Ok(config)
    }

    pub(crate) fn render_probe(&self, loopback: &str) -> Result<Value> {
        let mut config = self.render_network(false, None, loopback, PROBE_DNS_PREFER_GO)?;
        Ok(json!({"log":{"level":"error"}, "dns":config["dns"].take(),
            "outbounds":config["outbounds"].take(), "route":config["route"].take()}))
    }

    fn render_network(
        &self,
        ipv6: bool,
        cache_root: Option<&std::path::Path>,
        loopback: &str,
        prefer_go_for_uplink: bool,
    ) -> Result<Value> {
        let resolved = self.profile.with_services()?;
        let p = resolved.as_ref();
        p.validate_resolved()?;
        let active_rules: Vec<_> = p.active_rules().collect();
        let fallback = p.effective_fallback();
        // Other 只接管未命中流量。前置地址规则继续按个人配置的出口选择是否解析和使用哪个 DNS。
        let lookup_outlet = self.profile.address_lookup_outlet();
        let mut dns_servers = Vec::new();
        let node_resolver = if p.uses_network_dns() {
            "uplink"
        } else {
            let mut upstream = p.dns_upstream();
            upstream["tag"] = json!("upstream");
            dns_servers.push(upstream);
            "upstream"
        };
        let mut selector_servers = BTreeMap::new();
        let mut resolver = |outbound: &str| {
            let initial = if p.remote_outbound(outbound) {
                node_resolver
            } else {
                "uplink"
            };
            let switchable = p.switches_dns(outbound);
            // 跟随网络的出口组复用同一解析器，仍沿用可切换出口的缓存和 TTL 规则。
            let tag = if switchable && node_resolver != "uplink" {
                let tag = format!("{SELECTOR_DNS}{outbound}");
                selector_servers.insert(tag.clone(), initial);
                tag
            } else {
                initial.to_owned()
            };
            (tag, switchable)
        };
        let mut out = vec![json!({"type":"direct","tag":"direct","domain_resolver":"uplink"})];
        for n in &p.nodes {
            let mut node = n.outbound(self.passwords.get(&n.tag))?;
            if n.uses_loopback() {
                ensure!(!loopback.is_empty(), "未找到回环网卡");
                // 本机飞连端口始终经回环网卡连接，避免被默认 TUN 重新捕获。
                node["bind_interface"] = json!(loopback);
            }
            out.push(node);
        }
        for g in &p.groups {
            out.push(match &g.url_test {
                None=>json!({"type":"selector","tag":g.tag,"outbounds":g.outbounds,"default":g.selected}),
                Some(t)=>json!({"type":"urltest","tag":g.tag,"outbounds":g.outbounds,"url":t.url,"interval":format!("{}s",t.interval),"idle_timeout":format!("{}s",t.interval.max(1800)),"tolerance":t.tolerance}),
            });
        }
        if p.mode.is_rule() && p.rule_uses_shared_outlet(self.profile.rule_lookup_outlet()) {
            let choices: Vec<_> = std::iter::once("direct")
                .chain(p.nodes.iter().map(|node| node.tag.as_str()))
                .chain(p.groups.iter().map(|group| group.tag.as_str()))
                .collect();
            out.push(json!({"type":"selector","tag":"selected","outbounds":choices,"default":p.default_selection()}));
        }
        let mut inbound = vec![
            json!({"type":"mixed","tag":"mixed","listen":"127.0.0.1","listen_port":p.mixed_port,"set_system_proxy":p.system_proxy}),
        ];
        let mut rules = Vec::new();
        let (final_dns, switchable_final) = resolver(fallback);
        let (lookup_dns, switchable_lookup) = resolver(lookup_outlet);
        let mut dns = json!({"servers":dns_servers,"final":final_dns,"reverse_mapping":true});
        let mut dns_rules = Vec::new();
        let probe_names: BTreeSet<_> = p
            .lan_probe_domains
            .iter()
            .map(|name| name.trim_end_matches('.').to_ascii_lowercase())
            .collect();
        if !probe_names.is_empty() && active_rules.iter().any(|r| r.is_lan_template()) {
            dns_rules.extend(lan::dns_rules(&probe_names));
        }
        let mut uses_real_ip_domains = false;
        let retry = direct_dns::Retry::new(p, &active_rules, prefer_go_for_uplink);
        if p.tun {
            let mut addresses = vec![format!("{TUN_V4}/30")];
            let mut excluded = vec!["127.0.0.0/8"];
            // sing-box 把两个地址池共同作为缓存标识。改变任意一项都会清空已有 IPv4 映射。
            let mapped = json!({"type":"fakeip","tag":"mapped","inet4_range":"198.19.0.0/16","inet6_range":"fc00:198:19::/96"});
            if ipv6 {
                addresses.push(format!("{TUN_V6}/126"));
                excluded.push("::1/128");
            }
            inbound.push(json!({"type":"tun","tag":"tun","address":addresses,
                "auto_route":true,"strict_route":true,"route_exclude_address":excluded}));
            // 域名映射由用户的路由规则决定，只作用于进入 sing-box 的 DNS 查询。
            let domains = active_rules
                .iter()
                .filter(|r| r.action.as_deref() != Some("reject"))
                // DNS 请求无法得知后续连接的传输协议，遇到这种分歧时沿用默认出口的解析器。
                .filter_map(|r| {
                    Some((
                        r.domain_match()?,
                        retry.condition(r),
                        if r.network.is_some() {
                            fallback
                        } else {
                            r.outbound.as_str()
                        },
                    ))
                })
                .chain((p.mode == RoutingMode::Global).then(|| (json!({}), None, fallback)));
            for (mut rule, retry_condition, outbound) in domains {
                if !ipv6 {
                    let mut empty = rule.clone();
                    empty["query_type"] = json!(["AAAA"]);
                    empty["action"] = json!("predefined");
                    empty["rcode"] = json!("NOERROR");
                    dns_rules.push(empty);
                }
                let mut address = rule.clone();
                address["query_type"] = if ipv6 {
                    json!(["A", "AAAA"])
                } else {
                    json!(["A"])
                };
                let (server, switchable) = resolver(outbound);
                if !p.real_ip_domains.is_empty() {
                    uses_real_ip_domains = true;
                    let mut real = json!({"type":"logical","mode":"and",
                        "rules":[address, {"rule_set":[REAL_IP_DOMAINS]}],
                        "action":"route","server":server});
                    if switchable {
                        // 切换出口后，系统和应用也需要尽快重新查询该线路上的地址。
                        real["disable_cache"] = json!(true);
                        real["rewrite_ttl"] = json!(1);
                    }
                    dns_rules.push(real);
                }
                address["action"] = json!("route");
                address["server"] = json!("mapped");
                address["rewrite_ttl"] = json!(1);
                dns_rules.push(address);
                // 内核执行 resolve 时会跳过 Fake-IP。应用发来的地址查询仍由上面的映射处理。
                if let Some(condition) = retry_condition {
                    dns_rules.extend(direct_dns::lookup_rules(condition));
                }
                if p.mode.is_rule() {
                    // HTTPS/SVCB 等真实记录也遵循该域名的出口，以免引入另一线路的地址提示。
                    rule["action"] = json!("route");
                    if switchable {
                        rule["disable_cache"] = json!(true);
                    }
                    rule["server"] = json!(server);
                    dns_rules.push(rule);
                }
            }
            // 即使新模式不分配 Fake-IP，仍须识别应用缓存中上一模式分配的地址。
            dns["servers"].as_array_mut().unwrap().push(mapped);
            rules.push(
                json!({"inbound":"tun","network":["tcp","udp"],"port":53,"action":"hijack-dns"}),
            );
            rules.push(json!({"inbound":"tun","action":"sniff"}));
            rules.push(json!({"inbound":"tun","protocol":"dns","action":"hijack-dns"}));
        }
        // local 按当前出口网卡读取 macOS 解析器，使用内核拨号以免 DNS 查询回到 TUN。
        dns["servers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"local","tag":"uplink","prefer_go":prefer_go_for_uplink}));
        if retry.enabled() {
            selector_servers.insert(format!("{SELECTOR_DNS}{DIRECT_RETRY}"), "uplink");
        }
        for (tag, initial) in selector_servers {
            let servers = dns["servers"].as_array_mut().unwrap();
            let mut transport = servers
                .iter()
                .find(|s| s["tag"] == initial)
                .unwrap()
                .clone();
            transport["tag"] = json!(tag);
            servers.push(transport);
        }
        if switchable_final {
            dns_rules.push(json!({"action":"route","server":final_dns,"disable_cache":true}));
        }
        if !dns_rules.is_empty() {
            dns["rules"] = json!(dns_rules);
        }
        if p.has_corplink_tun_bypass() {
            // 虚拟机和网关的外层连接必须先于用户配置的公司网段分流。
            for condition in [
                if cfg!(windows) {
                    let exe = std::env::current_exe()?;
                    let base = exe
                        .parent()
                        .ok_or_else(|| anyhow::anyhow!("无法定位 Windows 程序目录"))?;
                    json!({"process_path":[base.join("corplink-vm").join("qemu-system-x86_64.exe")]})
                } else {
                    json!({"process_name":["limactl"]})
                },
                json!({"domain_suffix":["feilian.cn"]}),
            ] {
                let mut bypass = condition;
                bypass["inbound"] = json!("tun");
                bypass["action"] = json!("route");
                bypass["outbound"] = json!("direct");
                rules.push(bypass);
            }
        }
        let mut sets = BTreeSet::new();
        let mut resolved_networks = BTreeSet::new();
        let mut clash_resolved = BTreeSet::new();
        for (index, r) in active_rules.iter().enumerate() {
            sets.extend(&r.rule_set);
            // Clash 地址规则在其匹配位置解析。可切换出口的初选成员也可能在运行时改为代理。
            let local_lookup = r.is_lan_template();
            if local_lookup && !probe_names.is_empty() {
                rules.extend(lan::route_rules(&probe_names));
            }
            let require_lookup = r.no_resolve == Some(false);
            if (!local_lookup || p.tun)
                && r.has_address_condition()
                && r.no_resolve != Some(true)
                && (require_lookup || (!p.remote_outbound(lookup_outlet) && !switchable_lookup))
            {
                for network in ["tcp", "udp"] {
                    let applies =
                        |rule: &Rule| rule.network.as_deref().is_none_or(|n| n == network);
                    if !applies(r) || clash_resolved.contains(network) {
                        continue;
                    }
                    if require_lookup {
                        clash_resolved.insert(network);
                    } else if !resolved_networks.insert(network) {
                        continue;
                    }
                    let mut transport = json!({"network": network});
                    if local_lookup {
                        transport["inbound"] = json!("tun");
                    }
                    let mut conditions = vec![transport];
                    let mut retry_names = Vec::new();
                    let mut remote_names = Vec::new();
                    for later in &active_rules[index..] {
                        if !applies(later) {
                            continue;
                        }
                        if lookup_dns == "uplink"
                            && let Some(names) = retry.condition(later)
                        {
                            retry_names.push(names);
                        }
                        if (!require_lookup || (lookup_dns == "uplink" && retry.enabled()))
                            && !later.outbound.is_empty()
                            && (p.remote_outbound(&later.outbound)
                                || p.switches_dns(&later.outbound))
                            && let Some(mut names) = later.domain_match()
                        {
                            names["invert"] = json!(true);
                            if require_lookup {
                                remote_names.push(names);
                            } else {
                                conditions.push(names);
                            }
                        }
                    }
                    if !retry_names.is_empty() {
                        // 首个需要地址的规则就必须能重试，解析后仍由原位置的地址规则决定出口。
                        // 强制解析也要为代理域名保留原来的显式解析器。
                        let mut scope = direct_dns::mapped(
                            json!({"type":"logical","mode":"or","rules":retry_names}),
                        );
                        scope["rules"].as_array_mut().unwrap().extend(remote_names);
                        let mut scoped = conditions.clone();
                        scoped.push(scope.clone());
                        rules.push(json!({"type":"logical","mode":"and","rules":scoped,"action":"resolve"}));
                        scope["invert"] = json!(true);
                        conditions.push(scope);
                    }
                    let mut lookup = if conditions.len() == 1 {
                        conditions.remove(0)
                    } else {
                        json!({"type":"logical","mode":"and","rules":conditions})
                    };
                    lookup["action"] = json!("resolve");
                    lookup["server"] = json!(lookup_dns);
                    if switchable_lookup {
                        lookup["disable_cache"] = json!(true);
                    }
                    rules.push(lookup);
                }
            }
            if local_lookup || *r == &*lan::SERVICE_PRIVATE {
                rules.push(lan::direct_rule(r));
                continue;
            }
            if let Some(condition) = retry.condition(r) {
                // direct 自带的 domain_resolver 不经过 DNS 规则。仅在即将直连、尚未解析时查一次。
                let mut lookup = direct_dns::mapped(condition);
                lookup["rules"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"ip_cidr":["0.0.0.0/0","::/0"],"invert":true}));
                lookup["action"] = json!("resolve");
                rules.push(lookup);
            }
            let mut v = serde_json::to_value(r)?;
            // 分类名称仅供配置面板展示，内核只接收匹配条件和动作。
            v.as_object_mut().unwrap().remove("label");
            v.as_object_mut().unwrap().remove("corplink_rules_tag");
            v.as_object_mut().unwrap().remove("no_resolve");
            v["action"] = json!(r.action.as_deref().unwrap_or("route"));
            rules.push(v);
        }
        let mut cfg = json!({"log":{"level":"info","timestamp":true},"dns":dns,"inbounds":inbound,"outbounds":out,
          "route":{"auto_detect_interface":true,"default_domain_resolver":node_resolver,"rules":rules,"final":fallback}});
        let pack = if p.uses_local_rule_sets() { p.rule_data()? } else { None };
        let mut definitions = sets
            .into_iter()
            .map(|tag: &String| crate::rule_data::definition(pack.as_ref(), tag, cache_root))
            .collect::<Result<Vec<_>>>()?;
        for &tag in &retry.sets {
            definitions.push(crate::rule_data::definition(pack.as_ref(), tag, cache_root)?);
        }
        if let Some(private) = retry.private_domains() {
            definitions.push(private);
        }
        if uses_real_ip_domains {
            let mut names = BTreeMap::new();
            for pattern in &p.real_ip_domains {
                let (field, name) = real_ip_domain(pattern);
                names
                    .entry(field)
                    .or_insert_with(Vec::new)
                    .push(name.to_ascii_lowercase());
            }
            definitions.push(json!({"type":"inline","tag":REAL_IP_DOMAINS,"rules":[names]}));
        }
        if !definitions.is_empty() {
            cfg["route"]["rule_set"] = json!(definitions);
        }
        if p.tun || cfg["route"]["rule_set"].is_array() {
            cfg["experimental"]["cache_file"] = json!({"enabled":true,"store_fakeip":p.tun});
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn probe_renders_without_a_controller_token_or_listener() -> Result<()> {
        let mut snapshot: Snapshot = serde_json::from_value(
            json!({"profile": serde_json::from_str::<Value>(DEFAULT_PROFILE)?}),
        )?;
        snapshot.profile.service_groups = None;
        assert!(snapshot.render_config(false, None, "").is_err());
        let config = snapshot.render_probe("")?;
        assert_eq!(config["route"]["final"], "direct");
        assert_eq!(config["route"]["auto_detect_interface"], true);
        let uplink = config["dns"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["tag"] == "uplink")
            .unwrap();
        assert_eq!(uplink["type"], "local");
        assert_eq!(uplink["prefer_go"], !cfg!(target_os = "macos"));
        assert!(config.get("inbounds").is_none());
        assert!(config.get("experimental").is_none());
        Ok(())
    }
}
