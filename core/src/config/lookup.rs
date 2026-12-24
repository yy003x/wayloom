use super::{Profile, Rule, domain};
use crate::{Controller, speedtest};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    net::IpAddr,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    No,
    Possible,
    Yes,
}

// 使用随包内核的同一匹配器，域名边界、二进制规则集及 IP 语义随内核保持一致。
fn kernel_hits(host: &str, format: &str, input: &[u8]) -> Result<HashSet<usize>> {
    let mut command = Command::new(speedtest::kernel()?);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
    let mut child = command
        .args([
            "--disable-color",
            "rule-set",
            "match",
            "-f",
            format,
            "--",
            "stdin",
            host,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("无法启动规则匹配器")?;
    let written = child.stdin.take().context("缺少规则输入")?.write_all(input);
    let out = child.wait_with_output()?;
    ensure!(
        out.status.success(),
        "内核规则查询失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    written?;
    let mut hits = HashSet::new();
    for line in out
        .stderr
        .split(|b| *b == b'\n')
        .chain(out.stdout.split(|b| *b == b'\n'))
    {
        if let Some(index) = line.strip_prefix(b"match rules.[") {
            let n = index.split(|b| *b == b']').next().context("缺少规则序号")?;
            hits.insert(std::str::from_utf8(n)?.parse()?);
        }
    }
    Ok(hits)
}

impl Rule {
    fn has_inline_addresses(&self) -> bool {
        !(self.domain.is_empty()
            && self.domain_suffix.is_empty()
            && self.domain_keyword.is_empty()
            && self.ip_cidr.is_empty())
    }
}

impl Profile {
    fn lookup(&self, host: &str, network: &str) -> Result<Value> {
        let profile = self.with_services()?;
        let fallback = profile.effective_fallback();
        let mut matches = Vec::new();
        let mut first = None;
        let mut outlet = Some(fallback);
        let mut earlier_possible = false;
        if profile.mode.is_rule() {
            let rules: Vec<_> = profile
                .routes
                .ordered()
                .enumerate()
                .filter(|(_, r)| r.network.as_deref().is_none_or(|n| n == network))
                .collect();
            let mut inline = Vec::new();
            let mut priorities = Vec::new();
            for &(i, rule) in &rules {
                if rule.has_inline_addresses() {
                    inline.push(
                        json!({"domain":rule.domain, "domain_suffix":rule.domain_suffix,
                        "domain_keyword":rule.domain_keyword, "ip_cidr":rule.ip_cidr}),
                    );
                    priorities.push(i);
                }
            }
            let inline_hits = if inline.is_empty() {
                HashSet::new()
            } else {
                let data = serde_json::to_vec(&json!({"version":3, "rules":inline}))?;
                kernel_hits(host, "source", &data)?
                    .into_iter()
                    .map(|i| priorities.get(i).copied().context("内核返回了未知规则序号"))
                    .collect::<Result<HashSet<_>>>()?
            };
            let pack = if rules.iter().any(|(_, r)|r.rule_set.iter().any(|tag|crate::rule_data::is_local(tag))) {
                self.rule_data()?
            } else { None };
            let bundled: HashMap<_, _> = pack.iter().flat_map(|p|p.selection.tags.iter().map(String::as_str))
                .enumerate()
                .map(|(i, tag)| (tag, i))
                .collect();
            let mut needs_index = false;
            for tag in rules.iter().flat_map(|(_, r)| &r.rule_set) {
                let known = bundled.contains_key(tag.as_str());
                ensure!(
                    known || !crate::rule_data::is_local(tag)
                        || (pack.is_none() && crate::rule_data::legacy_tag(tag)),
                    "缺少规则集 {tag}，请先导入完整规则包"
                );
                needs_index |= known;
            }
            let set_hits = if needs_index {
                kernel_hits(
                    host,
                    "binary",
                    &pack.as_ref().context("缺少规则包")?.index,
                )?
            } else {
                HashSet::new()
            };
            let named = host.parse::<IpAddr>().is_err();
            let lookup_outlet = self.address_lookup_outlet();
            let automatic_lookup =
                !profile.remote_outbound(lookup_outlet) && !profile.switches_dns(lookup_outlet);
            // render_config 会跳过自动 DNS 查找，把后续显式代理域名原样交给上游。
            let mut last_remote_name = None;
            if named && automatic_lookup {
                for &(i, rule) in rules.iter().rev() {
                    if rule.outbound.is_empty()
                        || !(profile.remote_outbound(&rule.outbound)
                            || profile.switches_dns(&rule.outbound))
                    {
                        continue;
                    }
                    let sites: Vec<_> = rule
                        .rule_set
                        .iter()
                        .filter(|t| t.starts_with("geosite-"))
                        .collect();
                    let inline_hit = inline_hits.contains(&i);
                    let matched = (sites.is_empty() && inline_hit)
                        || sites.iter().any(|tag| {
                            bundled
                                .get(tag.as_str())
                                .is_some_and(|n| inline_hit || set_hits.contains(n))
                        });
                    if matched {
                        last_remote_name = Some(i);
                        break;
                    }
                }
            }
            let probe = named
                && profile
                    .lan_probe_domains
                    .iter()
                    .any(|d| d.trim_end_matches('.').eq_ignore_ascii_case(host));
            let mut lookup_possible = false;
            let mut automatic_attempted = false;
            for (i, rule) in rules {
                if named && rule.has_address_condition() && rule.no_resolve != Some(true) {
                    if rule.no_resolve == Some(false) {
                        lookup_possible = true;
                    } else if (!rule.is_lan_template() || profile.tun)
                        && !automatic_attempted
                        && automatic_lookup
                    {
                        automatic_attempted = true;
                        lookup_possible |= last_remote_name.is_none_or(|last| last < i);
                    }
                }
                let inline_hit = inline_hits.contains(&i);
                let unknown_ip = named
                    && !rule.ip_cidr.is_empty()
                    && (lookup_possible || (probe && rule.is_lan_template()));
                let mut hit = if rule.rule_set.is_empty() {
                    if inline_hit || !rule.has_inline_addresses() {
                        Hit::Yes
                    } else if unknown_ip {
                        Hit::Possible
                    } else {
                        Hit::No
                    }
                } else {
                    Hit::No
                };
                let mut needs_rule_set = false;
                for tag in &rule.rule_set {
                    // 索引中的每项都是单条可合并的目标地址规则，内联和集合条件取并集。
                    if let Some(index) = bundled.get(tag.as_str()) {
                        if inline_hit || set_hits.contains(index) {
                            hit = Hit::Yes;
                            break;
                        }
                        if unknown_ip || (named && lookup_possible && tag.starts_with("geoip-")) {
                            hit = Hit::Possible;
                        }
                    } else if inline_hit
                        || unknown_ip
                        || !named
                        || !tag.starts_with("geoip-")
                        || lookup_possible
                    {
                        hit = Hit::Possible;
                        needs_rule_set = true;
                    }
                }
                if named
                    && lookup_possible
                    && hit == Hit::Yes
                    && rule == &*super::lan::SERVICE_PRIVATE
                {
                    // 私有域名也可能已有公网地址，只有内核知道整组应答是否可直连。
                    hit = Hit::Possible;
                }
                if hit == Hit::No {
                    continue;
                }
                let priority = i + 1;
                let mut entry = json!({"priority":priority,"certain":hit == Hit::Yes});
                if hit == Hit::Possible {
                    entry["pending"] = json!(if needs_rule_set { "rule_set" } else { "dns" });
                }
                matches.push(entry);
                if first.is_none() {
                    if hit == Hit::Yes {
                        first = Some(priority);
                        outlet = (!rule.outbound.is_empty()).then_some(rule.outbound.as_str());
                    } else {
                        earlier_possible = true;
                    }
                }
            }
        }
        Ok(
            json!({"first":first,"uncertain":earlier_possible,"matches":matches,"fallback":fallback,
                "outlet":outlet,"mode":profile.mode}),
        )
    }
}

impl Controller {
    pub(crate) fn lookup_rule(&self, request: &Value) -> Result<Value> {
        let host = request["host"]
            .as_str()
            .unwrap_or("")
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        ensure!(
            host.parse::<IpAddr>().is_ok() || domain(&host),
            "请输入域名或 IP 地址"
        );
        let network = request["network"].as_str().unwrap_or("tcp");
        ensure!(matches!(network, "tcp" | "udp"), "请选择 TCP 或 UDP");
        let text = self.profile_text()?;
        let mut profile: Profile = serde_json::from_str(&text)?;
        Self::overlay_corp(&mut profile, &self.corp_path())?;
        profile.validate()?;
        let mut reply = profile.lookup(&host, network)?;
        reply["revision"] = json!(profile.rule_revision()?);
        Ok(reply)
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::config::DEFAULT_PROFILE;

    #[test]
    fn service_outlets_and_rule_overview_follow_the_rendered_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc["nodes"] = json!([
            {"tag":"n","server":"192.0.2.1","port":2082},
            {"tag":"corplink","server":"127.0.0.1","port":1080}
        ]);
        doc["groups"] = json!([
            {"tag":"travel","outbounds":["auto"],"selected":"auto"},
            {"tag":"auto","outbounds":["direct","n"],"selected":"n"},
            {"tag":"mixed","outbounds":["n","corplink"],"selected":"n"},
            {"tag":"nested-mixed","outbounds":["mixed"],"selected":"mixed"}
        ]);
        doc["selected"] = json!("direct");
        doc["service_rules"] = serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?;
        let mut p: Profile = serde_json::from_value(doc)?;
        p.rule_pack = Some(crate::rule_data::test_selection());
        assert_eq!(p.service_outlets().collect::<Vec<_>>(), ["direct", "travel", "auto", "n"]);
        assert_eq!(p.service_default("Overseas"), Some("travel"));
        assert!(p.upgrade_service_policy());
        for service in p.clone().service_names() {
            for tag in ["corplink", "mixed", "nested-mixed"] {
                assert!(p.select_service(service, tag.into()).is_err());
            }
            p.select_service(service, "travel".into())?;
        }
        p.validate()?;
        let save = |profile: &Profile| std::fs::write(ctl.profile_location(), serde_json::to_vec(profile).unwrap());
        save(&p)?;
        let summary = ctl.desktop_profile()?;
        assert_eq!(summary["service_outlets"], json!(["direct", "travel", "auto", "n"]));
        let overseas = &summary["service_entries"][3];
        assert_eq!(overseas["default_outlet"], "direct");
        assert_eq!(overseas["node"], "travel");
        assert_eq!(summary["uses_shared_outlet"], false);
        let lookup = p.lookup("www.disneyplus.com", "tcp")?;
        let row = &summary["rule_entries"][lookup["first"].as_u64().unwrap() as usize - 1];
        assert_eq!(row["service"], "Overseas");
        assert_eq!(row["outbound"], "Overseas");
        p.select_service("Overseas", String::new())?;
        save(&p)?;
        let followed = &ctl.desktop_profile()?["service_entries"][3];
        assert_eq!(followed["node"], Value::Null);
        assert_eq!(followed["default_outlet"], "direct");
        p.routes.ordinary = serde_json::from_value(json!([{"domain":["example.org"],"outbound":"selected"}]))?;
        save(&p)?;
        let updated = ctl.desktop_profile()?;
        assert_eq!(updated["uses_shared_outlet"], true);
        assert!(updated["rule_entries"][0].get("service").is_none());
        p.fallback = "selected".into();
        p.service_rules = Some(serde_json::from_value(json!([{"outbound":"Other"}]))?);
        p.service_policy = None;
        p.service_groups.as_mut().unwrap().insert("Other".into(), "n".into());
        p.routes.ordinary = serde_json::from_value(json!([{
            "ip_cidr":["192.0.2.0/24"],"no_resolve":false,"action":"reject"
        }]))?;
        save(&p)?;
        let with_dns_selector = ctl.desktop_profile()?;
        assert_eq!(with_dns_selector["uses_shared_outlet"], true);
        assert_eq!(with_dns_selector["fallback"], "n");
        Ok(())
    }

    #[test]
    fn overview_preserves_service_and_source_without_system_classifications() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = Controller::in_directory(dir.path());
        let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        p.select_service("Models", "direct".into())?;
        p.routes.personal = serde_json::from_value(json!([
            {"domain":["disabled.test"],"outbound":"service:Overseas"},
            {"domain":["personal.test"],"outbound":"service:Models"}
        ]))?;
        p.routes.ordinary = serde_json::from_value(json!([{"domain":["import.test"],"outbound":"Models"}]))?;
        std::fs::write(ctl.profile_location(), serde_json::to_vec(&p)?)?;
        let summary = ctl.desktop_profile()?;
        assert_eq!(summary["profile_path"], json!(ctl.profile_location()));
        for (field, source) in [("local_rules", "personal"), ("rule_entries", "import")] {
            let rules = summary[field].as_array().unwrap();
            assert_eq!(rules.len(), 1);
            assert_eq!(rules[0]["service"], "Models");
            assert_eq!(rules[0]["source"], source);
        }
        Ok(())
    }

    #[test]
    fn five_services_match_products_verification_hosts_regions_and_fallback() -> Result<()> {
        let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        p.rule_pack = Some(crate::rule_data::test_selection());
        p.service_rules = Some(serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?);
        assert_eq!(p.service_names(), ["Anthropic", "Models", "Mainland", "Overseas", "Other"]);
        p.initialize_service_policy();
        for name in p.clone().service_names().into_iter().filter(|id| *id != "Other") {
            p.select_service(name, "direct".into())?;
        }
        let expanded = p.with_services()?;
        for (host, expected) in [
            ("api.anthropic.com", "Anthropic"), ("bridge.claudeusercontent.com", "Anthropic"),
            ("gemini.google.com", "Models"), ("generativelanguage.googleapis.com", "Models"),
            ("aistudio.google.com", "Models"), ("antigravity.google", "Models"),
            ("daily-cloudcode-pa.googleapis.com", "Models"), ("businessaicode.eu.rep.googleapis.com", "Models"),
            ("accounts.google.com", "Models"), ("oauth2.googleapis.com", "Models"),
            ("mail.google.com", "Overseas"), ("drive.google.com", "Overseas"), ("www.google.co.jp", "Overseas"),
            ("antigravity-pa.googleapis.com","Models"), ("api.x.ai","Models"), ("grok.com", "Models"),
            ("grok.x.com", "Models"), ("accounts.spacexsi.com", "Models"), ("auth.grokusercontent.com", "Models"),
            ("auth.grokipedia.com", "Models"), ("challenges.cloudflare.com", "Models"), ("api.ipify.org", "Models"),
            ("cursor.com", "Overseas"), ("chatgpt.com", "Overseas"),
            ("api.openai.com", "Overseas"), ("auth.openai.com", "Overseas"), ("codex.openai.com", "Overseas"),
            ("www.github.com", "Overseas"), ("github.com", "Overseas"), ("www.google.com", "Overseas"),
            ("www.youtube.com", "Overseas"), ("www.apple.com", "Mainland"),
            ("notebooklm.google.com", "Overseas"), ("jules.google.com", "Overseas"), ("flow.google.com", "Overseas"),
            ("www.cloudflare.com", "Overseas"), ("sub.accounts.google.com", "Overseas"),
            ("x.com", "Overseas"), ("api.github.com","Overseas"), ("netflix.com", "Overseas"),
            ("dashscope.aliyuncs.com", "Mainland"), ("trial.cn-beijing.maas.aliyuncs.com", "Mainland"),
            ("llm-example.cn-beijing.maas.aliyuncs.com", "Mainland"),
            ("dashscope-intl.aliyuncs.com", "direct"), ("llm-example.ap-southeast-1.maas.aliyuncs.com", "direct"),
            ("www.taobao.com", "Mainland"), ("223.5.5.5", "Mainland"), ("2400:3200::1", "Mainland"),
            ("wikipedia.org", "Overseas"), ("8.8.8.8", "Overseas"), ("2606:4700:4700::1111", "Overseas"),
            ("unlisted-7d31-wayloom.com", "direct"), ("192.0.2.42", "direct"),
            ("127.0.0.1", "direct"), ("localhost", "direct"),
        ] {
            let reply = p.lookup(host, "tcp")?;
            let target = reply["first"].as_u64().map(|i| expanded.routes.ordered().nth(i as usize - 1).unwrap().outbound.as_str())
                .unwrap_or(expanded.effective_fallback());
            assert_eq!(target, expected, "{host}");
        }
        p.select_service("AI模型", String::new())?;
        let expanded = p.with_services()?;
        assert_eq!(expanded.routes.system.iter().find(|r| r.domain.iter().any(|host| host == "api.ipify.org")).unwrap().outbound, "direct");
        let rules = p.service_rules.as_mut().unwrap();
        let last = rules.len() - 1;
        rules.swap(0, last);
        assert!(p.validate().is_err());
        Ok(())
    }

    #[test]
    fn rule_query_uses_the_original_lookup_policy_with_an_other_override() -> Result<()> {
        let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        p.rule_pack = Some(crate::rule_data::test_selection());
        p.nodes =
            serde_json::from_value(json!([{"tag":"proxy","server":"192.0.2.1","port":1080}]))?;
        p.service_rules = Some(serde_json::from_value(json!([{"outbound":"Other"}]))?);
        p.routes.personal =
            serde_json::from_value(json!([{"ip_cidr":["203.0.113.0/24"],"action":"reject"}]))?;
        for (base, possible) in [("direct", true), ("proxy", false)] {
            p.fallback = base.into();
            for pin in ["direct", "proxy"] {
                let mut migrated = p.clone();
                migrated.service_groups.as_mut().unwrap().insert("Other".into(), pin.into());
                assert!(migrated.upgrade_service_policy());
                let result = migrated.lookup("unlisted.wayloom-check.net", "tcp")?;
                assert_eq!(result["fallback"], pin);
                assert_eq!(result["uncertain"], possible);
                assert_eq!(result["matches"][0]["priority"] == 1, possible);
            }
        }
        Ok(())
    }

    #[test]
    fn personal_service_references_keep_their_priority_when_a_pin_is_cleared() -> Result<()> {
        let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        p.rule_pack = Some(crate::rule_data::test_selection());
        p.nodes =
            serde_json::from_value(json!([{"tag":"Mainland","server":"192.0.2.1","port":1080}]))?;
        p.service_rules = Some(serde_json::from_value(json!([
            {"domain_suffix":["world.test"],"outbound":"Overseas"},{"outbound":"Other"}
        ]))?);
        p.routes.personal = serde_json::from_value(json!([
            {"domain":["example.world.test"],"outbound":"service:Mainland"},
            {"domain":["selector.world.test"],"outbound":"wayloom-Mainland-1"},
            {"domain":["node.world.test"],"outbound":"Mainland"}
        ]))?;
        for (pin, expected) in [("direct", "wayloom-Mainland-1"), ("", "direct")] {
            p.select_service("Mainland", pin.into())?;
            let expanded = p.with_services()?;
            assert_eq!(expanded.routes.personal.len(), 3);
            assert_eq!(expanded.routes.personal[0].outbound, expected);
            assert_eq!(expanded.routes.personal[1].outbound, expected);
            assert_eq!(expanded.routes.personal[2].outbound, "Mainland");
            assert_eq!(p.lookup("example.world.test", "tcp")?["first"], 1);
        }
        p.service_rules = Some(Vec::new());
        assert_eq!(p.with_services()?.routes.personal.len(), 1);
        Ok(())
    }

    #[test]
    fn domain_query_uses_kernel_matching_and_preserves_priority() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let controller = Controller::in_directory(dir.path());
        let mut p: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        p["rule_pack"] = json!(crate::rule_data::test_selection());
        p["service_rules"] = serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?;
        p["service_groups"] = json!({"Anthropic":"direct","Models":"node"});
        p["nodes"] = json!([{"tag":"node","server":"localhost","port":1081}]);
        p["rules"] = json!([
            {"domain":["api.anthropic.com"],"network":"tcp","outbound":"direct"},
            {"source":"import","domain_suffix":[".anthropic.com"],"outbound":"Models"}
        ]);
        std::fs::write(controller.profile_location(), serde_json::to_vec(&p)?)?;
        let lookup = |host, network| {
            controller.desktop_action("lookup-rule", json!({ "host":host, "network":network }))
        };
        let tcp = lookup("API.ANTHROPIC.COM.", "tcp")?;
        assert_eq!(tcp["first"], 1);
        assert_eq!(tcp["uncertain"], false);
        let hits = tcp["matches"].as_array().unwrap();
        assert_eq!(hits[1]["priority"], 2);
        let ordered = controller.desktop_profile()?;
        assert!(hits.iter().skip(2).any(|h| {
            ordered["rule_entries"][h["priority"].as_u64().unwrap() as usize - 2]["rule_set"]
                .as_array()
                .is_some_and(|sets| sets.contains(&json!("geosite-preset-anthropic")))
        }));
        let udp = lookup("anthropic.com", "udp")?;
        let udp_index = udp["first"].as_u64().unwrap() as usize;
        assert!(udp_index > 2);
        assert_eq!(
            ordered["rule_entries"][udp_index - 2]["outbound"],
            "Anthropic"
        );
        assert!(
            udp["matches"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["priority"] != 2)
        );
        assert!(
            lookup("notanthropic.com", "tcp")?["matches"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["priority"] != 2)
        );
        Ok(())
    }
    #[test]
    fn public_retry_sets_require_more_than_a_top_level_suffix() -> Result<()> {
        let matches = |tag, host| -> Result<bool> {
            let pack = crate::rule_data::Pack::verify(&crate::rule_data::test_pack())?;
            let data = pack.bytes(tag).unwrap();
            Ok(!kernel_hits(host, "binary", data)?.is_empty())
        };
        let unknown = "zz-not-in-geosite-data-unit999.cn";
        assert!(matches("geosite-builtin-cn", unknown)?);
        assert!(!matches("retry-cn", unknown)?);
        assert!(matches("retry-cn", "www.10086.cn")?);
        assert!(matches("retry-cn", "bailian.console.aliyun.com")?);
        assert!(!matches(
            "retry-overseas",
            "zz-not-in-geosite-data-unit999.apple"
        )?);
        assert!(matches("retry-overseas", "www.google.com")?);
        Ok(())
    }

    #[test]
    fn bundled_and_inline_destination_conditions_match_as_a_union() -> Result<()> {
        let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        p.rule_pack = Some(crate::rule_data::test_selection());
        p.service_groups = None;
        p.routes.ordinary = serde_json::from_value(json!([
            {"ip_cidr":["192.0.2.0/24"],"rule_set":["geoip-builtin-cn"],"outbound":"direct"},
            {"domain":["local.test"],"rule_set":["geosite-preset-anthropic"],"outbound":"direct"}]))?;
        for (host, priority) in [
            ("192.0.2.1", 1),
            ("223.5.5.5", 1),
            ("local.test", 2),
            ("api.anthropic.com", 2),
        ] {
            let result = p.lookup(host, "tcp")?;
            assert_eq!(result["first"], priority, "{host}");
        }
        let result = p.lookup("192.0.2.1", "tcp")?;
        assert_eq!(result["uncertain"], false);
        assert!(p.lookup("203.0.113.42", "tcp")?["first"].is_null());
        Ok(())
    }

    #[test]
    fn uncertain_candidate_precedes_definite_rule_and_direct_mode_skips_rules() -> Result<()> {
        let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        p.service_groups = None;
        p.routes.ordinary = serde_json::from_value(json!([
            {"rule_set":["geosite-external"],"outbound":"direct"},
            {"ip_cidr":["192.0.2.0/24"],"no_resolve":false,"outbound":"direct"},
            {"network":"tcp","action":"reject"}]))?;
        let r = p.lookup("host.example", "tcp")?;
        assert_eq!(
            (r["first"].as_u64(), r["uncertain"].as_bool()),
            (Some(3), Some(true))
        );
        assert_eq!(r["matches"][0]["pending"], "rule_set");
        assert_eq!(r["matches"][1]["pending"], "dns");
        assert!(r["outlet"].is_null());
        let ip = p.lookup("192.0.2.10", "udp")?;
        assert_eq!(ip["first"], 2);
        assert_eq!(ip["outlet"], "direct");
        p.mode = super::super::RoutingMode::Direct;
        let r = p.lookup("host.example", "tcp")?;
        assert!(r["first"].is_null());
        assert_eq!(r["fallback"], "direct");
        Ok(())
    }
}
