use super::{LAN_CIDRS, Rule};
use ipnet::IpNet;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::LazyLock};

// sing-box 的 ip_cidr 只要求命中一个地址。用补集排除同一应答中混有公网地址的情况。
fn outside_ranges<'a>(ranges: impl Iterator<Item = &'a str>) -> Vec<String> {
    let lan: Vec<_> = ranges.map(|s| s.parse::<IpNet>().unwrap()).collect();
    let mut pending: Vec<IpNet> = vec!["0.0.0.0/0".parse().unwrap(), "::/0".parse().unwrap()];
    let mut outside = Vec::new();
    while let Some(net) = pending.pop() {
        if lan.iter().any(|range| range.contains(&net)) {
            continue;
        }
        if lan.iter().any(|range| net.contains(range)) {
            pending.extend(net.subnets(net.prefix_len() + 1).unwrap());
        } else {
            outside.push(net.to_string());
        }
    }
    outside
}

static OUTSIDE_LAN: LazyLock<Vec<String>> = LazyLock::new(|| outside_ranges(LAN_CIDRS.into_iter()));

pub(super) static SERVICE_PRIVATE: LazyLock<Rule> = LazyLock::new(|| {
    let mut rule = Rule::lan_addresses();
    rule.no_resolve = Some(true);
    rule.rule_set.push("geosite-preset-private".into());
    rule.ip_cidr.extend(
        [
            "100.64.0.0/10",
            "224.0.0.0/4",
            "255.255.255.255/32",
            "ff00::/8",
        ]
        .map(String::from),
    );
    rule
});
static OUTSIDE_SERVICE_PRIVATE: LazyLock<Vec<String>> =
    LazyLock::new(|| outside_ranges(SERVICE_PRIVATE.ip_cidr.iter().map(String::as_str)));

pub(super) fn direct_rule(rule: &Rule) -> Value {
    // 更早的 Clash 地址规则也可能已解析过目标，混合答案不能整组交给局域网出口。
    let mut condition = json!({"ip_cidr":rule.ip_cidr});
    let outside = if rule.rule_set.is_empty() {
        &*OUTSIDE_LAN
    } else {
        condition["rule_set"] = json!(rule.rule_set);
        &*OUTSIDE_SERVICE_PRIVATE
    };
    json!({"type":"logical","mode":"and","rules":[
        condition,{"ip_cidr":outside,"invert":true}
    ],"action":"route","outbound":"direct"})
}

pub(super) fn dns_rules(names: &BTreeSet<String>) -> Vec<Value> {
    vec![
        json!({"inbound":"mixed","domain":names,"query_type":["A","AAAA"],
            "action":"evaluate","server":"uplink","timeout":"250ms"}),
        json!({"type":"logical","mode":"and","rules":[
            {"match_response":true,"response_rcode":"NOERROR","ip_cidr":LAN_CIDRS},
            {"match_response":true,"ip_cidr":*OUTSIDE_LAN,"invert":true}
        ],"action":"respond"}),
        // 空答案会让内核的 resolve 终止整条连接。未指定地址仅供这次内部查找表示未命中，
        // 不匹配局域网网段，路由在进入后续用户规则前还原原域名并清空探测地址。
        json!({"inbound":"mixed","domain":names,"query_type":["A","AAAA"],"action":"predefined",
            "answer":["*. IN A 0.0.0.0","*. IN AAAA ::"]}),
    ]
}

pub(super) fn route_rules(names: &BTreeSet<String>) -> Vec<Value> {
    // 反向映射也会给 IP 目标附上域名，只处理 mixed 收到的原始主机名。
    let named = |domains: Value, addresses: Value| {
        json!({"type":"logical","mode":"and","rules":[
            {"inbound":"mixed","domain":domains},{"ip_version":4,"invert":true},{"ip_version":6,"invert":true},addresses
        ]})
    };
    let mut rules = Vec::new();
    // 第一次查找保留更早的地址规则已经解析出的结果。未命中 IPv4 才查询 IPv6，
    // 内网应答直接留给紧随其后的局域网规则，两个地址族的结果不会合并。
    for (strategy, condition) in [
        (
            "ipv4_only",
            json!({"ip_cidr":["0.0.0.0/0","::/0"],"invert":true}),
        ),
        ("ipv6_only", json!({"ip_cidr":["0.0.0.0/32"]})),
    ] {
        let mut lookup = named(json!(names), condition);
        lookup["action"] = json!("resolve");
        lookup["strategy"] = json!(strategy);
        rules.push(lookup);
    }
    for name in names {
        let mut reset = named(json!([name]), json!({"ip_cidr":["::/128"]}));
        reset["action"] = json!("route-options");
        reset["override_address"] = json!(name);
        rules.push(reset);
    }
    rules
}
