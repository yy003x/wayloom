use super::empty_profile;
use crate::{
    Profile,
    config::{Group, Node, Rule, UrlTest, valid_tag},
    protocol::{Options, Protocol},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn boolean(v: &Value, key: &str) -> Result<Option<bool>> {
    match v.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => Ok(Some(true)),
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => Ok(Some(false)),
        _ => bail!("{key} 必须为 true 或 false"),
    }
}
fn strings(v: &Value) -> Result<Vec<String>> {
    v.as_array()
        .context("需要列表")?
        .iter()
        .map(|i| Ok(i.as_str().context("列表中需要名称")?.to_owned()))
        .collect()
}
fn tag(name: &str) -> String {
    if valid_tag(name) && !matches!(name, "direct" | "selected" | "reject") {
        name.to_owned()
    } else {
        format!("proxy-{:x}", Sha256::digest(name.as_bytes()))[..30].to_owned()
    }
}

type Names = BTreeMap<String, String>;
fn target(names: &Names, name: &str) -> Result<String> {
    names
        .get(name)
        .cloned()
        .with_context(|| format!("找不到出口 {name}"))
}

fn node(raw: &Value, t: String, label: &str) -> Result<Node> {
    let protocol = match string(raw, "type") {
        "socks5" => Protocol::Socks5,
        "http" => Protocol::Http,
        "ss" => Protocol::Shadowsocks,
        "trojan" => Protocol::Trojan,
        "vless" => Protocol::Vless,
        other => bail!("暂不支持的节点协议 {other}"),
    };
    for key in raw.as_object().context("节点需要键值配置")?.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "name"
                    | "type"
                    | "server"
                    | "port"
                    | "username"
                    | "password"
                    | "uuid"
                    | "cipher"
                    | "network"
                    | "udp"
                    | "tls"
                    | "sni"
                    | "servername"
                    | "alpn"
                    | "client-fingerprint"
                    | "reality-opts"
                    | "ws-opts"
                    | "grpc-opts"
                    | "flow"
                    | "skip-cert-verify"
                    | "tfo"
                    | "icon"
            ),
            "暂不支持节点选项 {key}"
        );
    }
    ensure!(
        boolean(raw, "skip-cert-verify")? != Some(true),
        "该节点要求关闭 TLS 证书校验"
    );
    let ws = &raw["ws-opts"];
    let grpc = &raw["grpc-opts"];
    let reality = &raw["reality-opts"];
    if let Some(fields) = ws.as_object() {
        ensure!(
            fields
                .keys()
                .all(|k| matches!(k.as_str(), "path" | "headers")),
            "暂不支持此 WebSocket 选项"
        );
        if let Some(h) = ws["headers"].as_object() {
            ensure!(
                h.keys().all(|k| k.eq_ignore_ascii_case("host")),
                "只支持 WebSocket Host 请求头"
            );
        }
    }
    if let Some(fields) = grpc.as_object() {
        ensure!(
            fields.keys().all(|k| k == "grpc-service-name"),
            "暂不支持此 gRPC 选项"
        );
    }
    if let Some(fields) = reality.as_object() {
        ensure!(
            fields
                .keys()
                .all(|k| matches!(k.as_str(), "public-key" | "short-id")),
            "暂不支持此 Reality 选项"
        );
    }
    let options = Options {
        method: string(raw, "cipher").into(),
        tls: boolean(raw, "tls")?.unwrap_or(false),
        server_name: raw["servername"]
            .as_str()
            .unwrap_or(string(raw, "sni"))
            .into(),
        alpn: if raw["alpn"].is_null() {
            vec![]
        } else {
            strings(&raw["alpn"])?
        },
        fingerprint: string(raw, "client-fingerprint").into(),
        reality_key: string(reality, "public-key").into(),
        short_id: string(reality, "short-id").into(),
        flow: string(raw, "flow").into(),
        transport: string(raw, "network").into(),
        path: string(ws, "path").into(),
        host: ws["headers"]
            .as_object()
            .and_then(|h| h.iter().find(|(k, _)| k.eq_ignore_ascii_case("host")))
            .and_then(|(_, v)| v.as_str())
            .unwrap_or("")
            .into(),
        grpc_service: string(grpc, "grpc-service-name").into(),
        udp: boolean(raw, "udp")?,
        tcp_fast_open: boolean(raw, "tfo")?.unwrap_or(false),
    };
    let port = raw["port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .or_else(|| raw["port"].as_str()?.parse().ok())
        .context("端口无效")?;
    let key = if protocol == Protocol::Vless {
        "uuid"
    } else {
        "password"
    };
    Ok(Node {
        tag: t,
        label: label.into(),
        protocol,
        options: Some(options),
        server: string(raw, "server").into(),
        port,
        username: string(raw, "username").into(),
        credential: None,
        password: raw[key].as_str().map(str::to_owned),
    })
}

fn fields(s: &str) -> Result<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0_u16;
    let mut begin = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => {
                depth += 1;
                ensure!(depth <= 32, "规则嵌套过深");
            }
            ')' => depth = depth.checked_sub(1).context("规则括号不匹配")?,
            ',' if depth == 0 => {
                parts.push(s[begin..i].trim());
                begin = i + 1;
            }
            _ => {}
        }
    }
    ensure!(depth == 0, "规则括号不匹配");
    parts.push(s[begin..].trim());
    Ok(parts)
}
fn inner(s: &str) -> Result<&str> {
    s.strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .context("逻辑规则缺少括号")
}
fn atom(t: &str, v: &str) -> Result<Rule> {
    let mut r = Rule::default();
    match t {
        "DOMAIN" => r.domain.push(v.into()),
        "DOMAIN-SUFFIX" => r.domain_suffix.push(v.into()),
        "DOMAIN-KEYWORD" => r.domain_keyword.push(v.into()),
        "IP-CIDR" | "IP-CIDR6" => r.ip_cidr.push(v.into()),
        "GEOSITE" => r
            .rule_set
            .push(format!("geosite-{}", v.to_ascii_lowercase())),
        "GEOIP" => r.rule_set.push(format!("geoip-{}", v.to_ascii_lowercase())),
        "NETWORK" => {
            let net = v.to_ascii_lowercase();
            ensure!(matches!(net.as_str(), "tcp" | "udp"), "未知网络条件");
            r.network = Some(net);
        }
        _ => bail!("暂不支持规则条件 {t}"),
    }
    Ok(r)
}
fn conditions(t: &str, body: &str) -> Result<Vec<Rule>> {
    if !matches!(t, "AND" | "OR") {
        return Ok(vec![atom(t, body)?]);
    }
    let mut result = Vec::new();
    let mut network = None;
    for part in fields(inner(body)?)? {
        let mut c = fields(inner(part)?)?;
        let no_resolve = c.last() == Some(&"no-resolve");
        if no_resolve {
            c.pop();
        }
        ensure!(c.len() == 2, "逻辑条件无效");
        if t == "AND" && c[0] == "NETWORK" {
            ensure!(network.is_none(), "重复的网络条件");
            network = atom(c[0], c[1])?.network;
        } else {
            ensure!(t == "OR" || result.is_empty(), "暂不支持这些条件相交");
            let mut nested = conditions(c[0], c[1])?;
            if no_resolve {
                for rule in &mut nested {
                    rule.no_resolve = Some(true);
                }
            }
            result.extend(nested);
            ensure!(result.len() <= 32768, "规则展开过大");
        }
    }
    ensure!(!result.is_empty(), "缺少目标条件");
    if let Some(net) = network {
        for r in &mut result {
            ensure!(r.network.is_none(), "重复网络条件");
            r.network = Some(net.clone());
        }
    }
    Ok(result)
}
fn routing(line: &str, names: &Names, p: &mut Profile) -> Result<bool> {
    let mut f = fields(line)?;
    let no_resolve = f.last() == Some(&"no-resolve");
    if no_resolve {
        f.pop();
    }
    if f.first() == Some(&"MATCH") {
        ensure!(f.len() == 2, "MATCH 需要兜底出口");
        p.fallback = target(names, f[1])?;
        ensure!(p.fallback != "reject", "暂不支持拒绝全部的兜底");
        return Ok(true);
    }
    ensure!(f.len() == 3, "规则参数数量无效");
    let dest = target(names, f[2])?;
    for mut r in conditions(f[0], f[1])? {
        if dest == "reject" {
            r.action = Some("reject".into());
        } else {
            r.outbound = dest.clone();
        }
        if r.has_address_condition() {
            r.no_resolve = Some(no_resolve || r.no_resolve == Some(true));
        }
        p.rules.push(r);
    }
    Ok(false)
}

pub(super) fn convert(doc: &Value, use_rules: bool, issues: &mut Vec<String>) -> Result<Profile> {
    ensure!(
        doc.is_object()
            && ["proxies", "proxy-groups", "rules", "proxy-providers"]
                .iter()
                .any(|k| doc.get(*k).is_some()),
        "请选择 Wayloom JSON 或 Clash YAML 配置"
    );
    let mut p = empty_profile()?;
    let mut names = Names::from([
        ("DIRECT".into(), "direct".into()),
        ("REJECT".into(), "reject".into()),
    ]);
    for key in ["proxy-providers", "rule-providers", "sub-rules", "script"] {
        if !use_rules && key != "proxy-providers" {
            continue;
        }
        if doc
            .get(key)
            .is_some_and(|v| !v.is_null() && !v.as_object().is_some_and(|o| o.is_empty()))
        {
            issues.push(format!("暂不支持 {key}，请使用包含完整节点和规则的配置"));
        }
    }
    let list = |k: &str| -> Result<&[Value]> {
        match doc.get(k) {
            None => Ok(&[]),
            Some(v) => Ok(v
                .as_array()
                .with_context(|| format!("{k} 需要列表"))?
                .as_slice()),
        }
    };
    for raw in list("proxies")? {
        let name = string(raw, "name");
        let t = if string(raw, "type") == "direct" {
            "direct".to_owned()
        } else {
            tag(name)
        };
        if name.is_empty()
            || (names.insert(name.into(), t.clone()).is_some()
                && !(name == "DIRECT" && t == "direct"))
        {
            issues.push("节点名称为空或重复".into());
            continue;
        }
        if t == "direct" {
            for key in raw.as_object().context("直连节点需要键值配置")?.keys() {
                if !matches!(key.as_str(), "name" | "type" | "icon") {
                    issues.push(format!("直连节点 {name} 暂不支持选项 {key}"));
                }
            }
            continue;
        }
        match node(raw, t, name) {
            Ok(n) => p.nodes.push(n),
            Err(e) => issues.push(format!("节点 {name}：{e}")),
        }
    }
    let groups = list("proxy-groups")?;
    for g in groups {
        let name = string(g, "name");
        if name.is_empty() || names.insert(name.into(), tag(name)).is_some() {
            issues.push("出口组名称为空或重复".into());
        }
    }
    for g in groups {
        let name = string(g, "name");
        let group = (|| -> Result<Group> {
            ensure!(
                matches!(string(g, "type"), "select" | "url-test"),
                "暂不支持 {} 策略组",
                string(g, "type")
            );
            ensure!(
                g.get("use").is_none()
                    && ![
                        "include-all",
                        "include-all-proxies",
                        "include-all-providers"
                    ]
                    .iter()
                    .any(|k| g[*k].as_bool() == Some(true))
                    && [
                        "filter",
                        "exclude-filter",
                        "exclude-type",
                        "disable-udp",
                        "expected-status",
                        "interface-name",
                        "routing-mark"
                    ]
                    .iter()
                    .all(|k| g.get(k).is_none() || g[*k].as_bool() == Some(false)),
                "暂不支持动态组成员"
            );
            let mut outbounds = Vec::new();
            for s in strings(&g["proxies"])? {
                let t = target(&names, &s)?;
                if !outbounds.contains(&t) {
                    outbounds.push(t);
                }
            }
            Ok(Group {
                tag: tag(name),
                label: name.into(),
                url_test: if string(g, "type") == "url-test" {
                    let integer = |name: &str, default: u64| -> Result<u64> {
                        match g.get(name) {
                            None => Ok(default),
                            Some(v) => v.as_u64().context("测速间隔或容差无效"),
                        }
                    };
                    Some(UrlTest {
                        url: g["url"]
                            .as_str()
                            .unwrap_or("https://www.gstatic.com/generate_204")
                            .into(),
                        interval: integer("interval", 300)?.try_into()?,
                        tolerance: integer("tolerance", 50)?.try_into()?,
                    })
                } else {
                    None
                },
                selected: outbounds.first().context("组内缺少节点")?.clone(),
                outbounds,
            })
        })();
        match group {
            Ok(g) => p.groups.push(g),
            Err(e) => issues.push(format!("出口组 {name}：{e}")),
        }
    }
    p.selected = p
        .groups
        .first()
        .map(|g| g.tag.clone())
        .or_else(|| p.nodes.first().map(|n| n.tag.clone()));
    if !use_rules {
        return Ok(p);
    }
    let mut matched = false;
    for (i, v) in list("rules")?.iter().enumerate() {
        if matched {
            issues.push(format!("第 {} 条在 MATCH 之后，不会生效", i + 1));
            break;
        }
        let result = v
            .as_str()
            .context("规则需要字符串")
            .and_then(|s| routing(s, &names, &mut p));
        match result {
            Ok(final_rule) => matched = final_rule,
            Err(e) => issues.push(format!("第 {} 条规则：{e}", i + 1)),
        }
        if issues.len() >= 100 {
            issues.push("问题超过 100 项，请先修正以上条目".into());
            break;
        }
    }
    Ok(p)
}
