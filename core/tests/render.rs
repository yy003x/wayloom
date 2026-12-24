use serde_json::json;
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
};
use wayloom_backend::{Profile, Snapshot};

#[path = "../../tests/support/rule_pack.rs"]
mod rule_pack;
use rule_pack::attach_pack;

fn example() -> Snapshot {
    let mut profile: Profile =
        serde_json::from_str(include_str!("../../config/sing-box/profile.default.json")).unwrap();
    profile.service_groups = None;
    Snapshot {
        profile,
        secret: "0123456789abcdef0123456789abcdef".into(),
        passwords: BTreeMap::new(),
        password_revisions: BTreeMap::new(),
    }
}

#[test]
fn imported_service_rules_render_the_assigned_node_group_or_direct() {
    let mut s = example();
    let mut doc: serde_json::Value =
        serde_json::from_str(include_str!("../../config/sing-box/profile.default.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    s.profile = serde_json::from_value(doc.clone()).unwrap();
    s.profile.mixed_port = 1080;
    let fresh = s.render_in(dir.path()).unwrap();
    assert!(
        !fresh["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["tag"] == "corplink")
    );
    let mut needs_corp = s.profile.clone();
    needs_corp.routes.personal =
        serde_json::from_value(json!([{"domain":["office.test"],"outbound":"corplink"}])).unwrap();
    assert!(needs_corp.validate().is_err());
    needs_corp.mixed_port = 2080;
    needs_corp.validate().unwrap();
    assert_eq!(fresh["route"]["final"], "direct");
    assert!(fresh["route"]["rule_set"].is_null());
    check_kernel(&fresh);
    attach_pack(&mut doc, true);
    doc["nodes"] = json!([
        {"tag":"office","server":"192.0.2.1","port":1080},
        {"tag":"travel","server":"192.0.2.2","port":1080}
    ]);
    doc["groups"] = json!([{"tag":"Home","outbounds":["office","travel"],"selected":"travel"}]);
    doc["service_groups"] =
        json!({"Anthropic":"office","AI模型":"direct","大陆网站":"direct","海外网站":"travel","其他默认":"travel"});
    s.profile = serde_json::from_value(doc.clone()).unwrap();
    let config = s.render_in(dir.path()).unwrap();
    check_kernel(&config);
    assert_eq!(config["route"]["final"], "Other");
    assert_eq!(config["dns"]["final"], "upstream");
    let out = config["outbounds"].as_array().unwrap();
    for (tag, member) in [
        ("Anthropic", "office"),
        ("Models", "direct"),
        ("Overseas", "travel"),
        ("Mainland", "direct"),
        ("Other", "travel"),
        ("Home", "travel"),
    ] {
        assert_eq!(
            out.iter().find(|o| o["tag"] == tag).unwrap()["default"],
            member
        );
    }
    let sets = config["route"]["rule_set"].as_array().unwrap();
    assert!(sets.iter().all(|set| set["type"] == "local"
        && std::path::Path::new(set["path"].as_str().unwrap()).is_file()));
    let routes = config["route"]["rules"].as_array().unwrap();
    for (host, expected) in [
        ("downloads.claude.ai", "Anthropic"),
        ("fuck-claude.vercel.app", "Anthropic"),
        ("grok.x.com", "Models"),
        ("api.x.ai", "Models"),
        ("challenges.cloudflare.com", "Models"),
        ("api.ipify.org", "Models"),
    ] {
        let found = routes.iter().find(|r| {
            r["outbound"].is_string()
                && (r["domain"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|s| s == host))
                    || r["domain_suffix"].as_array().is_some_and(|v| {
                        v.iter()
                            .filter_map(|s| s.as_str())
                            .any(|suffix| host == suffix || host.ends_with(&format!(".{suffix}")))
                    }))
        });
        assert_eq!(found.unwrap()["outbound"], expected, "{host}");
    }
    doc["groups"][0]["tag"] = json!("Models");
    s.profile = serde_json::from_value(doc.clone()).unwrap();
    let config = s.render_in(dir.path()).unwrap();
    check_kernel(&config);
    let derived = config["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["tag"] == "wayloom-Models-1")
        .unwrap();
    assert_eq!(derived["default"], "direct");
    doc["service_groups"]["大陆网站"] = json!("Models");
    s.profile = serde_json::from_value(doc.clone()).unwrap();
    let grouped = s.render_in(dir.path()).unwrap();
    check_kernel(&grouped);
    let mainland = grouped["outbounds"]
        .as_array().unwrap().iter()
        .find(|o| o["tag"] == "Mainland").unwrap();
    assert_eq!(mainland["outbounds"], json!(["Models"]));
    doc["nodes"].as_array_mut().unwrap()
        .push(json!({"tag":"corplink","server":"127.0.0.1","port":1080}));
    doc["groups"][0]["outbounds"] = json!(["corplink", "travel"]);
    assert!(
        serde_json::from_value::<Profile>(doc)
            .unwrap()
            .validate()
            .is_err()
    );
}
#[test]
fn mixed_and_tun_are_accepted_by_installed_kernel() {
    let mut s = example();
    for (tun, system_proxy) in [(false, false), (true, false), (false, true), (true, true)] {
        s.profile.tun = tun;
        s.profile.system_proxy = system_proxy;
        let value = s.render().unwrap();
        let ins = value["inbounds"].as_array().unwrap();
        assert_eq!(ins.iter().any(|i| i["type"] == "tun"), tun);
        assert_eq!(ins[0]["listen"], "127.0.0.1");
        assert_eq!(ins[0]["set_system_proxy"], system_proxy);
        let rules = value["route"]["rules"].as_array().unwrap();
        assert_eq!(value["route"]["final"], "direct");
        assert_eq!(
            value["dns"]["servers"][0],
            json!({"type":"udp","tag":"upstream","server":"223.5.5.5"})
        );
        assert_eq!(value["dns"]["final"], "uplink");
        assert!(
            value["dns"]["servers"]
                .as_array()
                .unwrap()
                .contains(&json!({"type":"local","tag":"uplink","prefer_go":true}))
        );
        assert_eq!(value["outbounds"][0]["domain_resolver"], "uplink");
        assert_eq!(value["route"]["default_domain_resolver"], "upstream");
        assert!(value["dns"].get("rules").is_none());
        assert!(s.profile.tun_checks.company_url.is_none());
        assert!(rules.iter().all(|r| r.get("outbound").is_none()));
        assert_eq!(rules.iter().any(|r| r["action"] == "hijack-dns"), tun);
        check_kernel(&value);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn direct_retry_is_limited_to_mapped_public_names_on_fixed_dns() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = example();
    let mut doc = json!({"tun":true,"system_proxy":false,"mixed_port":2080,"api_port":2081,
        "nodes":[{"tag":"node","server":"edge.example","port":1080}],
        "lan_probe_domains":["printer.example"],"rules":[],
        "internal_rules":[{"domain_suffix":["corp.aliyun.com"],"outbound":"direct"}],
        "system_rules":[],"service_groups":{"Mainland":"direct","Overseas":"node"},"final":"node"});
    attach_pack(&mut doc, true);
    let render = |s: &mut Snapshot, doc: &serde_json::Value| {
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        s.render_in(dir.path()).unwrap()
    };
    let config = render(&mut s, &doc);
    check_kernel(&config);
    let dns = config["dns"]["rules"].as_array().unwrap();
    let retry = "wayloom:selector:direct:retry";
    let index = dns.iter().position(|r| r["server"] == retry).unwrap();
    assert_eq!(dns[index - 3]["server"], "mapped");
    assert_eq!(dns[index - 2]["action"], "evaluate");
    assert_eq!(dns[index - 2]["server"], "uplink");
    assert!(dns[index - 2].get("timeout").is_none());
    assert_eq!(dns[index - 1]["action"], "respond");
    assert_eq!(dns[index]["rules"][1]["query_type"], "A");
    assert_eq!(dns[index]["disable_cache"], true);
    let routes = config["route"]["rules"].as_array().unwrap();
    let direct = routes
        .iter()
        .position(|r| r["outbound"] == "Mainland" && r["rule_set"] == json!(["geosite-builtin-cn"]))
        .unwrap();
    assert_eq!(routes[direct - 1]["action"], "resolve");
    assert_eq!(routes[direct - 1]["rules"][0], dns[index]["rules"][0]);
    assert_eq!(
        dns[index]["rules"][0]["rules"][0],
        json!({"inbound":"tun","rule_set":["retry-cn"]})
    );
    let excluded = &dns[index]["rules"][0]["rules"][1];
    assert_eq!(excluded["invert"], true);
    assert!(
        excluded["rule_set"]
            .as_array()
            .unwrap()
            .contains(&json!("wayloom:local-only"))
    );
    let private = config["route"]["rule_set"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["tag"] == "wayloom:local-only")
        .unwrap();
    assert_eq!(
        private["rules"][0]["domain"],
        json!(["edge.example", "printer.example"])
    );
    assert_eq!(
        private["rules"][1]["domain_suffix"],
        json!(["corp.aliyun.com"])
    );
    assert_eq!(dns.iter().filter(|r| r["server"] == retry).count(), 1);

    for mode in ["network", "mixed", "proxy", "switchable"] {
        let mut changed = doc.clone();
        match mode {
            "network" => changed["dns"] = json!({"type":"local"}),
            "mixed" => changed["tun"] = json!(false),
            "proxy" => changed["service_groups"]["Mainland"] = json!("node"),
            _ => {
                changed["groups"] =
                    json!([{"tag":"auto","outbounds":["node","direct"],"selected":"direct"}]);
                changed["service_groups"]["Mainland"] = json!("auto");
            }
        }
        let cfg = render(&mut s, &changed);
        assert!(
            !cfg["dns"]["servers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["tag"] == retry),
            "{mode}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn first_address_lookup_splits_tun_retry_from_regular_uplink() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = example();
    let mut doc=serde_json::to_value(&s.profile).unwrap();
    attach_pack(&mut doc, false);
    s.profile=serde_json::from_value(doc).unwrap();
    s.profile.tun = true;
    s.profile.routes.system = serde_json::from_value(json!([
        {"ip_cidr":["10.0.0.0/8"],"action":"reject"},
        {"rule_set":["geosite-builtin-cn","geoip-builtin-cn"],"outbound":"direct"}
    ]))
    .unwrap();
    let cfg = s.render_in(dir.path()).unwrap();
    check_kernel(&cfg);
    let rules = cfg["route"]["rules"].as_array().unwrap();
    let address = rules.iter().position(|r| r["action"] == "reject").unwrap();
    let lookups: Vec<_> = rules[..address]
        .iter()
        .filter(|r| r["action"] == "resolve")
        .collect();
    assert_eq!(lookups.len(), 4);
    for (pair, network) in lookups.chunks_exact(2).zip(["tcp", "udp"]) {
        assert_eq!(pair[0]["rules"][0]["network"], network);
        assert_eq!(pair[0]["rules"][0], pair[1]["rules"][0]);
        assert!(pair[0].get("server").is_none());
        let mut scope = pair[0]["rules"][1].clone();
        assert_eq!(
            scope["rules"][0]["rules"][0]["rules"][0],
            json!({"inbound":"tun","rule_set":["retry-cn"]})
        );
        scope["invert"] = json!(true);
        assert_eq!(pair[1]["rules"][1], scope);
        assert_eq!(pair[1]["server"], "uplink");
    }
    assert_eq!(rules[address + 1]["action"], "resolve");
    assert_eq!(rules[address + 2]["outbound"], "direct");
}

#[test]
fn network_dns_uses_the_physical_resolver_for_nodes_and_switchable_groups() {
    let mut s = example();
    let mut profile = serde_json::to_value(&s.profile).unwrap();
    profile["dns"] = json!({"type":"local"});
    profile["nodes"] = json!([{"tag":"proxy","server":"proxy.example","port":1080}]);
    profile["groups"] = json!([{"tag":"work","outbounds":["proxy","direct"],"selected":"proxy"}]);
    profile["final"] = json!("work");
    profile["rules"] = json!([{"domain":["office.example"],"outbound":"work"}]);
    profile["real_ip_domains"] = json!(["office.example"]);
    let uplink = json!({"type":"local","tag":"uplink","prefer_go":true});
    for tun in [false, true] {
        profile["tun"] = json!(tun);
        s.profile = serde_json::from_value(profile.clone()).unwrap();
        assert_eq!(s.profile.dns_upstream(), profile["dns"]);
        assert_eq!(
            serde_json::to_value(&s.profile).unwrap()["dns"],
            profile["dns"]
        );
        let cfg = s.render().unwrap();
        assert_eq!(cfg["route"]["default_domain_resolver"], "uplink");
        assert_eq!(cfg["dns"]["final"], "uplink");
        let servers = cfg["dns"]["servers"].as_array().unwrap();
        assert_eq!(
            servers
                .iter()
                .filter(|s| s["type"] != "fakeip")
                .collect::<Vec<_>>(),
            [&uplink]
        );
        if tun {
            let rules = cfg["dns"]["rules"].as_array().unwrap();
            assert!(rules.iter().any(|r| r["server"] == "mapped"));
            assert!(rules.iter().any(|r| r["server"] == "uplink"
                && r["disable_cache"] == true
                && r["rewrite_ttl"] == 1));
        }
        check_kernel(&cfg);
    }
    for invalid in [
        json!({"type":"local","server":"1.1.1.1"}),
        json!({"type":"https"}),
    ] {
        profile["dns"] = invalid;
        assert!(serde_json::from_value::<Profile>(profile.clone()).is_err());
    }
}

#[test]
fn address_lookup_respects_network_and_remote_domain_routes() {
    let mut s = example();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["nodes"] = json!([{"tag":"office","server":"127.0.0.1","port":1080}]);
    doc["final"] = json!("direct");
    doc["rules"] = json!([
        {"network":"udp","ip_cidr":["192.0.2.0/24"],"outbound":"direct"},
        {"domain_suffix":["corp.example"],"outbound":"office"},
        {"network":"tcp","ip_cidr":["10.0.0.0/8"],"outbound":"office"}
    ]);
    s.profile = serde_json::from_value(doc).unwrap();
    let cfg = s.render().unwrap();
    let rules = cfg["route"]["rules"].as_array().unwrap();
    assert_eq!(
        rules[0],
        json!({"action":"resolve","server":"uplink","type":"logical","mode":"and",
        "rules":[{"network":"udp"},{"domain_suffix":["corp.example"],"invert":true}]})
    );
    assert_eq!(rules[2]["outbound"], "office");
    assert_eq!(
        rules[3],
        json!({"action":"resolve","server":"uplink","network":"tcp"})
    );
    check_kernel(&cfg);
}

#[test]
fn other_changes_the_final_outlet_without_changing_earlier_address_lookups() {
    let mut s = example();
    let dir = tempfile::tempdir().unwrap();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["nodes"] = json!([{"tag":"office","server":"192.0.2.1","port":1080}]);
    doc["selected"] = json!("office");
    attach_pack(&mut doc,false);
    doc["service_rules"] = json!([{"outbound":"Other"}]);
    for (base, no_resolve, expected_dns) in [
        ("direct", None, Some("uplink")),
        ("office", None, None),
        ("selected", Some(false), Some("wayloom:selector:selected")),
        ("direct", Some(true), None),
    ] {
        doc["final"] = json!(base);
        doc["rules"] = json!([{"ip_cidr":["192.0.2.0/24"],"action":"reject"}]);
        if let Some(value) = no_resolve {
            doc["rules"][0]["no_resolve"] = json!(value);
        }
        for other in ["direct", "office"] {
            doc["service_groups"] = json!({"Other":other});
            s.profile = serde_json::from_value(doc.clone()).unwrap();
            let cfg = s.render_in(dir.path()).unwrap();
            assert_eq!(cfg["route"]["final"], "Other");
            assert_eq!(
                cfg["dns"]["final"],
                if other == "office" {
                    "upstream"
                } else {
                    "uplink"
                }
            );
            let rules = cfg["route"]["rules"].as_array().unwrap();
            let reject = rules.iter().position(|r| r["action"] == "reject").unwrap();
            let lookups: Vec<_> = rules[..reject]
                .iter()
                .filter(|r| r["action"] == "resolve")
                .collect();
            assert_eq!(lookups.len(), if expected_dns.is_some() { 2 } else { 0 });
            assert!(lookups.iter().all(|r| r["server"].as_str() == expected_dns));
            check_kernel(&cfg);
        }
    }
}

#[test]
fn existing_doh_templates_only_probe_explicit_local_hostnames() {
    use wayloom_backend::imports::{Template, template_rules};
    let dir = tempfile::tempdir().unwrap();
    let mut s = example();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["dns"] = json!({"type":"https","server":"1.1.1.1"});
    doc["nodes"] = json!([{"tag":"proxy","server":"127.0.0.1","port":1080}]);
    attach_pack(&mut doc,false);
    for template in [Template::Basic, Template::China] {
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        template_rules(&mut s.profile, template).unwrap();
        for selected in ["proxy", "direct"] {
            s.profile.selected = Some(selected.into());
            let cfg = s.render_in(dir.path()).unwrap();
            assert!(
                !cfg["dns"]["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["action"] == "evaluate")
            );
            assert!(
                !cfg["route"]["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["action"] == "resolve")
            );
        }
        s.profile.lan_probe_domains = vec!["Office.Example.".into(), "office.example".into()];
        let cfg = s.render_in(dir.path()).unwrap();
        let probe = &cfg["dns"]["rules"][0];
        assert_eq!(probe["domain"], json!(["office.example"]));
        assert_eq!(probe["inbound"], "mixed");
        assert_eq!(probe["timeout"], "250ms");
        check_kernel(&cfg);
    }
    for invalid in ["+.example", "10.0.0.1", "bad..", "-bad.name"] {
        s.profile.lan_probe_domains = vec![invalid.into()];
        assert!(s.profile.validate().is_err());
    }
}

#[test]
fn remote_default_receives_unresolved_names_and_keeps_ip_rules() {
    let mut s = example();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["nodes"] = json!([{"tag":"office","server":"127.0.0.1","port":1080}]);
    doc["groups"] = json!([{"tag":"work","outbounds":["office","direct"],"selected":"office"}]);
    doc["selected"] = json!("work");
    doc["rules"] = json!([{"ip_cidr":["192.0.2.0/24"],"action":"reject"}]);
    for fallback in ["office", "work", "selected"] {
        doc["final"] = json!(fallback);
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        let cfg = s.render().unwrap();
        let rules = cfg["route"]["rules"].as_array().unwrap();
        assert!(rules.iter().all(|rule| rule["action"] != "resolve"));
        assert!(rules.iter().any(
            |rule| rule["action"] == "reject" && rule["ip_cidr"] == doc["rules"][0]["ip_cidr"]
        ));
        assert_eq!(cfg["route"]["final"], fallback);
        check_kernel(&cfg);
    }
}

#[test]
fn group_depth_is_independent_of_definition_order() {
    for depth in [32, 33] {
        let mut groups: Vec<_> = (0..depth)
            .map(|i| {
                let target = if i + 1 == depth {
                    "direct".to_owned()
                } else {
                    format!("g{}", i + 1)
                };
                json!({"tag":format!("g{i}"),"outbounds":[target],"selected":target})
            })
            .collect();
        for _ in 0..2 {
            let mut p = example().profile;
            p.groups = serde_json::from_value(json!(groups)).unwrap();
            assert_eq!(p.validate().is_ok(), depth == 32);
            groups.reverse();
        }
    }
}

#[test]
fn tun_dns_follows_the_selected_exit_and_preserves_fake_ip_precedence() {
    let mut s = example();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["tun"] = json!(true);
    doc["nodes"] = json!([{"tag":"office","server":"proxy.example","port":1080}]);
    doc["groups"] = json!([{"tag":"work","outbounds":["office","direct"],"selected":"office"}]);
    doc["final"] = json!("work");
    doc["rules"] = json!([
        {"domain_suffix":["work.example"],"outbound":"work"},
        {"domain_suffix":["lan.example"],"outbound":"direct"},
        {"domain_suffix":["office.example"],"outbound":"office"},
        {"domain_suffix":["udp.example"],"network":"udp","outbound":"direct"}
    ]);
    for selection in ["office", "direct"] {
        doc["groups"][0]["selected"] = json!(selection);
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        let cfg = s.render().unwrap();
        assert_eq!(cfg["dns"]["final"], "wayloom:selector:work");
        let rules = cfg["dns"]["rules"].as_array().unwrap();
        for (name, server) in [
            ("work.example", "wayloom:selector:work"),
            ("udp.example", "wayloom:selector:work"),
            ("lan.example", "uplink"),
            ("office.example", "upstream"),
        ] {
            let mut matching = rules.iter().filter(|r| r["domain_suffix"] == json!([name]));
            assert!(matching.any(|r| r["server"] == "mapped"
                && r["query_type"].as_array().unwrap().contains(&json!("A"))));
            let real = matching.next().unwrap();
            assert_eq!(real["server"], server);
            assert!(real.get("query_type").is_none());
        }
        check_kernel(&cfg);
    }
    doc["final"] = json!("office");
    s.profile = serde_json::from_value(doc).unwrap();
    let cfg = s.render().unwrap();
    let udp_domain = cfg["dns"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["domain_suffix"] == json!(["udp.example"]) && r.get("query_type").is_none())
        .unwrap();
    assert_eq!(udp_domain["server"], "upstream");
}

#[test]
fn real_ip_domains_only_change_dns_for_mapped_names() {
    let mut s = example();
    assert!(
        serde_json::to_value(&s.profile)
            .unwrap()
            .get("real_ip_domains")
            .is_none()
    );
    let mixed = s.render().unwrap();
    s.profile.real_ip_domains = vec!["office.example".into(), "+.lab.example".into()];
    assert_eq!(s.render().unwrap(), mixed);

    s.profile.tun = true;
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["nodes"] = json!([{"tag":"office","server":"proxy.example","port":1080}]);
    doc["groups"] = json!([{"tag":"work","outbounds":["office","direct"],"selected":"office"}]);
    doc["rules"] = json!([
        {"domain_suffix":["example"],"outbound":"work"},
        {"domain_suffix":["test"],"outbound":"office"}
    ]);
    s.profile = serde_json::from_value(doc.clone()).unwrap();
    let filtered = s.render().unwrap();
    s.profile.real_ip_domains.clear();
    let original = s.render().unwrap();
    assert_eq!(filtered["route"]["rules"], original["route"]["rules"]);
    assert_eq!(filtered["route"]["final"], original["route"]["final"]);
    assert_eq!(filtered["dns"]["servers"], original["dns"]["servers"]);
    assert_eq!(filtered["dns"]["final"], original["dns"]["final"]);
    let mut rules = filtered["dns"]["rules"].as_array().unwrap().iter();
    for old in original["dns"]["rules"].as_array().unwrap() {
        if old["server"] == "mapped" {
            let real = rules.next().unwrap();
            assert_eq!(real["mode"], "and");
            assert_eq!(
                real["rules"],
                json!([
                    {"domain_suffix":old["domain_suffix"], "query_type":old["query_type"]},
                    {"rule_set":["wayloom:real-ip-domains"]}
                ])
            );
            if old["domain_suffix"] == json!(["example"]) {
                assert_eq!(real["server"], "wayloom:selector:work");
                assert_eq!(real["disable_cache"], true);
                assert_eq!(real["rewrite_ttl"], 1);
            } else {
                assert_eq!(real["server"], "upstream");
                assert!(real.get("disable_cache").is_none());
                assert!(real.get("rewrite_ttl").is_none());
            }
        }
        assert_eq!(rules.next(), Some(old));
    }
    assert!(rules.next().is_none());
    check_kernel(&filtered);

    doc["mode"] = json!("global");
    s.profile = serde_json::from_value(doc).unwrap();
    let global = s.render().unwrap();
    let rules = global["dns"]["rules"].as_array().unwrap();
    let mapped = rules.iter().position(|r| r["server"] == "mapped").unwrap();
    let real = &rules[mapped - 1];
    assert_eq!(
        real["rules"],
        json!([
            {"query_type":rules[mapped]["query_type"]}, {"rule_set":["wayloom:real-ip-domains"]}
        ])
    );
    assert_eq!(real["server"], global["dns"]["final"]);
    assert_eq!(real["disable_cache"], true);
    assert_eq!(real["rewrite_ttl"], 1);
    assert!(rules.last().unwrap().get("rewrite_ttl").is_none());
    check_kernel(&global);
    for bad in [
        "",
        "+.",
        "*.example",
        "a..",
        "-a.example",
        "a:53",
        "https://a.test",
        "127.0.0.1",
    ] {
        s.profile.real_ip_domains = vec![bad.into()];
        assert!(
            s.profile
                .validate()
                .unwrap_err()
                .to_string()
                .contains("真实 IP 域名无效"),
            "{bad}"
        );
    }
}

fn check_kernel(value: &serde_json::Value) {
    let mut child = Command::new("sing-box")
        .args(["check", "-c", "/dev/stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("请先执行 make deps");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&value).unwrap())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn portable_profile_keeps_nodes_groups_and_uses_the_configured_dns_upstream() {
    let mut s = example();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["dns"] = json!({"type":"https","server":"1.1.1.1"});
    doc["nodes"] = json!([{"tag":"office","server":"192.0.2.10","port":1080,"username":"sample","password":"test-only"}]);
    doc["groups"] = json!([{"tag":"work","outbounds":["office","direct"],"selected":"office"}]);
    doc["rules"] = json!([{"domain":["git.example.org"],"outbound":"work"}]);
    doc["tun"] = json!(true);
    s.profile = serde_json::from_value(doc.clone()).unwrap();
    let portable = serde_json::to_value(&s.profile).unwrap();
    assert_eq!(portable["groups"], doc["groups"]);
    assert_eq!(portable["nodes"], doc["nodes"]);
    let cfg = s.render().unwrap();
    assert_eq!(
        cfg["dns"]["servers"][0],
        json!({"tag":"upstream","type":"https","server":"1.1.1.1"})
    );
    assert_eq!(
        cfg["route"]["rules"][0],
        json!({"inbound":"tun","network":["tcp","udp"],"port":53,"action":"hijack-dns"})
    );
    assert!(
        cfg["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["tag"] == "work" && o["default"] == "office")
    );
    check_kernel(&cfg);
    doc["groups"][0]["outbounds"] = json!(["work"]);
    s.profile = serde_json::from_value(doc).unwrap();
    assert!(s.render().is_err());
}
#[test]
fn optional_profile_uses_deduplicated_sets_and_native_reject() {
    let mut s = example();
    s.profile =
        serde_json::from_str(include_str!("../../config/sing-box/profile.example.json")).unwrap();
    s.profile.tun = true;
    let cfg = s.render().unwrap();
    let sets = cfg["route"]["rule_set"].as_array().unwrap();
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0]["tag"], "geosite-github");
    let rules = cfg["route"]["rules"].as_array().unwrap();
    let custom_domain = json!(["git.example.com"]);
    let outer = rules
        .iter()
        .position(|r| r["process_name"] == json!(["limactl"]))
        .unwrap();
    let office = rules
        .iter()
        .position(|r| r["domain"] == custom_domain && r["outbound"] == "corplink")
        .unwrap();
    assert!(outer < office);
    assert!(
        !rules
            .iter()
            .any(|r| r["outbound"] == "direct" && r["port"] == json!([7244, 7245]))
    );
    assert!(
        cfg["dns"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["domain"] == custom_domain
                && r["server"] == "mapped"
                && r["rewrite_ttl"] == 1)
    );
    for (field, target) in [
        ("domain", custom_domain),
        ("ip_cidr", json!(["192.0.2.0/24"])),
    ] {
        assert!(rules.iter().any(|r| r[field] == target
            && r["network"] == "udp"
            && r["action"] == "reject"
            && r.get("outbound").is_none()));
        assert!(
            rules.iter().any(|r| r[field] == target
                && r["network"] == "tcp"
                && r["outbound"] == "corplink")
        );
    }
    check_kernel(&cfg);
}
#[test]
fn switching_mode_keeps_saved_rules_and_changes_effective_traffic() {
    let mut s = example();
    let mut doc = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../config/sing-box/profile.example.json"
    ))
    .unwrap();
    doc["tun"] = json!(true);
    for (mode, final_tag) in [
        ("direct", "direct"),
        ("global", "public-proxy"),
        ("rule", "direct"),
    ] {
        doc["mode"] = json!(mode);
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        let cfg = s.render().unwrap();
        let expected = if mode == "rule" {
            &doc["final"]
        } else {
            &json!(final_tag)
        };
        assert_eq!(cfg["route"]["final"], *expected);
        assert_eq!(cfg["route"]["rule_set"].is_array(), mode == "rule");
        assert_eq!(cfg["dns"]["rules"].is_array(), mode != "direct");
        assert_eq!(cfg["dns"]["servers"][1]["type"], "fakeip");
        assert_eq!(
            cfg["dns"]["final"],
            if mode == "global" {
                "upstream"
            } else {
                "uplink"
            }
        );
        assert_eq!(
            cfg["experimental"]["cache_file"],
            json!({"enabled":true,"store_fakeip":true})
        );
        assert_eq!(
            serde_json::to_value(&s.profile).unwrap()["rules"],
            doc["rules"]
        );
        assert!(
            cfg["route"]["rules"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["action"] == "hijack-dns")
        );
        if mode == "global" {
            let dual = cfg["inbounds"][1]["address"].as_array().unwrap().len() == 2;
            let types = if dual {
                json!(["A", "AAAA"])
            } else {
                json!(["A"])
            };
            assert_eq!(
                cfg["dns"]["rules"].as_array().unwrap().last().unwrap(),
                &json!({"query_type":types,"action":"route","server":"mapped","rewrite_ttl":1})
            );
        }
        check_kernel(&cfg);
    }
}

#[test]
fn named_group_stands_alone_and_selected_is_only_rendered_if_referenced() {
    let mut s = example();
    let mut doc = serde_json::to_value(&s.profile).unwrap();
    doc["nodes"] = json!([{"tag":"origin","label":"线路","server":"127.0.0.1","port":1080}]);
    doc["groups"] = json!([{"tag":"group","outbounds":["origin","direct"],"selected":"origin"}]);
    doc["rules"] = json!([{"label":"站点","domain_suffix":[".example.org"],"outbound":"group"}]);
    for (mode, final_tag) in [
        ("rule", "direct"),
        ("global", "group"),
        ("direct", "direct"),
    ] {
        doc["mode"] = json!(mode);
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        let cfg = s.render().unwrap();
        assert_eq!(cfg["route"]["final"], final_tag);
        let selectors: Vec<_> = cfg["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["type"] == "selector")
            .map(|o| o["tag"].as_str().unwrap())
            .collect();
        assert_eq!(selectors, ["group"]);
        assert!(!cfg.to_string().contains("\"label\""));
        check_kernel(&cfg);
    }
    doc["mode"] = json!("rule");
    for (target, fallback) in [("selected", "direct"), ("group", "selected")] {
        doc["rules"][0]["outbound"] = json!(target);
        doc["final"] = json!(fallback);
        doc["selected"] = json!("origin");
        s.profile = serde_json::from_value(doc.clone()).unwrap();
        let cfg = s.render().unwrap();
        assert!(
            cfg["outbounds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["tag"] == "selected" && o["default"] == "origin")
        );
        check_kernel(&cfg);
    }
}

#[test]
fn privileged_renderer_rejects_arbitrary_fields_and_bad_targets() {
    let mut s = example();
    let mut v = serde_json::to_value(&s.profile).unwrap();
    v["log"] = json!({"output":"/tmp/file"});
    assert!(serde_json::from_value::<Profile>(v).is_err());
    s.profile =
        serde_json::from_str(include_str!("../../config/sing-box/profile.example.json")).unwrap();
    s.profile.nodes[0].port = s.profile.mixed_port;
    assert!(s.render().is_err());
    s.profile.nodes[0].port = 1080;
    s.profile.routes.ordinary[0].outbound = "missing".into();
    assert!(s.render().is_err());
}
