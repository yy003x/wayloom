use super::{DIRECT_RETRY, Profile, Rule, SELECTOR_DNS};
use serde_json::{Value, json};
use std::collections::BTreeSet;

// 只允许签名规则包提供的公网域名库。不能把任意 .cn、个人直连规则或默认出口当作公网证明。
fn retry_set(tag: &str) -> Option<&'static str> {
    match tag {
        "geosite-builtin-cn" => Some("retry-cn"),
        "geosite-preset-geolocation-!cn" => Some("retry-overseas"),
        _ => None,
    }
}
const PRIVATE: &str = "wayloom:local-only";

#[derive(Default)]
pub(super) struct Retry {
    outlets: BTreeSet<String>,
    pub sets: BTreeSet<&'static str>,
    names: Vec<Value>,
    excluded_sets: BTreeSet<String>,
}

impl Retry {
    pub fn new(profile: &Profile, rules: &[&Rule], runtime: bool) -> Self {
        let mut retry = Self::default();
        if !cfg!(target_os = "macos") || !runtime || !profile.tun
            || profile.uses_network_dns() || profile.rule_pack.is_none()
        {
            return retry;
        }
        for rule in rules {
            if rule.network.is_none()
                && rule.rule_set.iter().any(|tag| retry_set(tag).is_some())
                && !profile.remote_outbound(&rule.outbound)
                && !profile.switches_dns(&rule.outbound)
            {
                retry.outlets.insert(rule.outbound.clone());
                retry
                    .sets
                    .extend(rule.rule_set.iter().filter_map(|tag| retry_set(tag)));
            }
        }
        if !retry.enabled() {
            return retry;
        }
        retry.excluded_sets.insert(PRIVATE.into());
        // 企业清单也包含明确要求直连的主机。即使被更早的个人规则覆盖，也不能走外部重试。
        let names: BTreeSet<_> = profile
            .lan_probe_domains
            .iter()
            .chain(profile.nodes.iter().map(|node| &node.server))
            .filter(|name| name.parse::<std::net::IpAddr>().is_err())
            .map(|name| name.trim_end_matches('.').to_ascii_lowercase())
            .collect();
        let mut private = json!({"domain_suffix":["local","localhost","home.arpa","internal","lan",
            "in-addr.arpa","ip6.arpa","feilian.cn"],"domain_regex":["^[^.]+$"]});
        if !names.is_empty() {
            private["domain"] = json!(names);
        }
        if rules
            .iter()
            .any(|r| r.rule_set.iter().any(|s| s == "geosite-preset-private"))
        {
            retry.excluded_sets.insert("geosite-preset-private".into());
        }
        retry.names.push(private);
        for rule in rules
            .iter()
            .copied()
            .filter(|r| {
                r.network.is_some()
                    || profile
                        .nodes
                        .iter()
                        .any(|n| n.is_corplink() && n.tag == r.outbound)
            })
            .chain(
                profile
                    .routes
                    .internal
                    .iter()
                    .filter(|r| r.network.is_none()),
            )
        {
            let Some(mut condition) = rule.domain_match() else {
                continue;
            };
            // inline 规则集不能嵌套引用其他规则集。
            let fields = condition.as_object_mut().unwrap();
            fields.remove("rule_set");
            retry.excluded_sets.extend(
                rule.rule_set
                    .iter()
                    .filter(|s| s.starts_with("geosite-"))
                    .cloned(),
            );
            if !fields.is_empty() {
                retry.names.push(condition);
            }
        }
        retry
    }

    pub fn enabled(&self) -> bool {
        !self.outlets.is_empty()
    }

    pub fn private_domains(self) -> Option<Value> {
        self.enabled()
            .then(|| json!({"type":"inline","tag":PRIVATE,"rules":self.names}))
    }

    pub fn condition(&self, rule: &Rule) -> Option<Value> {
        if !self.outlets.contains(&rule.outbound) || rule.network.is_some() {
            return None;
        }
        let sites: Vec<_> = rule.rule_set.iter().filter_map(|s| retry_set(s)).collect();
        (!sites.is_empty()).then(|| {
            json!({"type":"logical","mode":"and","rules":[
                {"inbound":"tun","rule_set":sites}, {"rule_set":self.excluded_sets,"invert":true}
            ]})
        })
    }
}

// TUN 还原 Fake-IP 后目标为域名。真实 IP 上嗅探到的主机名不能触发此解析。
pub(super) fn mapped(condition: Value) -> Value {
    json!({"type":"logical","mode":"and","rules":[condition,
        {"ip_version":4,"invert":true},{"ip_version":6,"invert":true}]})
}

pub(super) fn lookup_rules(condition: Value) -> [Value; 3] {
    let conditions = json!([condition, {"query_type":"A"}]);
    [
        // 企业探测地址与系统专用域名要到运行时才能识别，首次查询保留内核完整等待时间。
        json!({"type":"logical","mode":"and","rules":conditions,
            "action":"evaluate","server":"uplink"}),
        json!({"type":"logical","mode":"or","rules":[
            {"match_response":true,"ip_accept_any":true},
            {"match_response":true,"response_rcode":"NXDOMAIN"},
            {"match_response":true,"response_rcode":"REFUSED"}
        ],"action":"respond"}),
        json!({"type":"logical","mode":"and","rules":conditions,
            "action":"route","server":format!("{SELECTOR_DNS}{DIRECT_RETRY}"),"disable_cache":true}),
    ]
}
