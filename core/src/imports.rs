mod clash;
mod subscription;
#[cfg(not(windows))]
use crate::{Change, platform::ApplyMode};
use crate::{
    Controller, Profile,
    config::{DEFAULT_PROFILE, RoutingMode, Rule},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};
pub use subscription::fetch_subscription;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub updated: u64,
    pub nodes: Vec<String>,
    pub groups: Vec<String>,
    #[serde(default)]
    pub template: Template,
    // 沿用作者规则时，只有用户另选过默认出口才覆盖后续的 MATCH。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) local_fallback: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    pub data: String,
    #[serde(default)]
    pub mode: Option<RoutingMode>,
    pub url: Option<String>,
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub confirm_empty: bool,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub credentials: BTreeMap<String, String>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub template: Template,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Template {
    #[default]
    Original,
    Basic,
    China,
    Services,
}

pub fn template_rules(p: &mut Profile, policy: Template) -> Result<()> {
    template_draft(p, policy)?;
    ensure!(
        p.selected.is_some() || policy == Template::Services,
        "请先添加一个节点"
    );
    Ok(())
}

fn use_service_groups(p: &mut Profile) {
    p.mode = RoutingMode::Rule;
    p.upgrade_service_policy();
    p.service_groups.get_or_insert_with(BTreeMap::new);
    p.initialize_service_policy();
}

pub fn template_draft(p: &mut Profile, policy: Template) -> Result<()> {
    ensure!(policy != Template::Original, "请选择分流模板");
    ensure!(
        policy != Template::Services || p.has_service_rules(),
        "请先在「分流规则」点击「从 GitLab 导入服务规则」，或选择其他路由模板"
    );
    p.routes.ordinary.clear();
    p.routes.system.clear();
    if policy == Template::Services {
        use_service_groups(p);
        return Ok(());
    }
    p.service_groups = None;
    p.service_policy = None;
    if p.selected.as_deref().is_none_or(|t| t == "direct") {
        p.selected = p
            .groups
            .first()
            .map(|g| g.tag.clone())
            .or_else(|| p.nodes.first().map(|n| n.tag.clone()));
    }
    p.routes.system = vec![
        Rule {
            label: "局域网".into(),
            domain: vec!["localhost".into()],
            domain_suffix: ["local", "lan", "localdomain", "home.arpa"]
                .map(String::from)
                .into(),
            outbound: "direct".into(),
            ..Rule::default()
        },
        Rule::lan_addresses(),
    ];
    if policy == Template::China {
        p.routes.system.push(Rule {
            label: "中国大陆直连".into(),
            rule_set: vec!["geosite-builtin-cn".into(), "geoip-builtin-cn".into()],
            outbound: "direct".into(),
            ..Rule::default()
        });
    }
    p.fallback = "selected".into();
    Ok(())
}

struct Candidate {
    profile: Profile,
    issues: Vec<String>,
    empty_refresh: bool,
    format: &'static str,
    base: String,
    missing: Vec<Value>,
    supplied: usize,
}

fn outlet_label(profile: &Profile, tag: &str) -> String {
    if tag == "direct" {
        return "直连".into();
    }
    profile
        .nodes
        .iter()
        .find(|n| n.tag == tag)
        .map(|n| &n.label)
        .or_else(|| {
            profile
                .groups
                .iter()
                .find(|g| g.tag == tag)
                .map(|g| &g.label)
        })
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| tag.into())
}

pub(crate) fn live_selected_label(profile: &Profile, state: &Value) -> Result<String> {
    let member = state["proxies"]["selected"]["now"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("当前内核未启用动态选择器")?;
    Ok(outlet_label(profile, member))
}

impl Controller {
    pub fn subscription_status(&self) -> Result<Value> {
        Ok(self
            .profile()?
            .subscription
            .filter(|s| s.url.is_some())
            .map_or(Value::Null, |s| json!({"id":s.id,"updated":s.updated})))
    }
    pub fn subscription_url(&self, expected: Option<&str>) -> Result<String> {
        let source = self.profile()?.subscription.context("尚未保存订阅")?;
        ensure!(
            expected.is_none_or(|id| id == source.id),
            crate::desktop::Failure::new("source_changed", "订阅来源已更改，请重新下载")
        );
        let url = source
            .url
            .as_deref()
            .context("订阅缺少 HTTPS 地址，请重新订阅")?;
        ensure!(
            valid_url(url) && format!("{:x}", Sha256::digest(url.as_bytes())) == source.id,
            "订阅地址与当前来源不匹配，请确认原地址或选择更换订阅"
        );
        Ok(url.to_owned())
    }

    pub(crate) fn prepare_refresh(&self, source_id: &str) -> Result<ImportRequest> {
        let url = self.subscription_url(Some(source_id))?;
        let mut request = ImportRequest {
            data: fetch_subscription(&url)?,
            source_id: Some(source_id.to_owned()),
            refresh: true,
            ..Default::default()
        };
        let preview = self.preview_import(&request)?;
        ensure!(
            preview["issues"].as_array().is_some_and(Vec::is_empty)
                && preview["empty_refresh"] == false,
            "订阅更新需要确认，请在「订阅节点」重新预览"
        );
        request.base = Some(preview["base"].as_str().context("缺少配置版本")?.to_owned());
        Ok(request)
    }

    fn import_candidate(&self, req: &ImportRequest) -> Result<Candidate> {
        self.import_candidate_from(req, self.profile_text()?)
    }

    fn import_candidate_from(&self, req: &ImportRequest, text: String) -> Result<Candidate> {
        ensure!(req.data.len() <= 4 << 20, "导入文件超过 4 MiB");
        let base = crate::profile_revision(&text);
        ensure!(
            req.base.as_ref().is_none_or(|expected| expected == &base),
            crate::desktop::Failure::new("profile_conflict", "本地配置已变化，请重新预览")
        );
        let mut current: Profile = serde_json::from_str(&text)?;
        current.upgrade_service_policy();
        current.stabilize_service_rules();
        let mut issues = Vec::new();
        let doc: Value =
            serde_yaml_ng::from_str(req.data.trim_start_matches('\u{feff}')).map_err(|e| {
                anyhow::anyhow!(
                    "配置语法错误，第 {} 行",
                    e.location().map(|l| l.line()).unwrap_or(1)
                )
            })?;
        let native = doc.get("nodes").is_some() && doc.get("final").is_some();
        let was_nodes_only = !native
            && doc
                .get("rules")
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty));
        let policy = if req.refresh {
            let source = current.subscription.as_ref().ok_or_else(|| {
                crate::desktop::Failure::new("source_changed", "原订阅已移除，请重新选择来源")
            })?;
            ensure!(
                req.source_id.as_ref() == Some(&source.id)
                    && req.url.as_ref().is_none_or(|url| valid_url(url)
                        && format!("{:x}", Sha256::digest(url.as_bytes())) == source.id),
                crate::desktop::Failure::new("source_changed", "订阅来源已更改，请重新下载")
            );
            source.template
        } else {
            req.template
        };
        let mut p = if native {
            ensure!(doc.get("internal_rules").is_none(), "请在「飞连内网」导入 corplink-rules.json");
            // 导入磁盘上的个人文件时，固定引用沿用本机的系统分类；分享文件自带完整分类。
            let input = self.resolve_service_file(serde_json::to_string(&doc)?)?;
            serde_json::from_str::<Profile>(&input)
                .map_err(|_| anyhow::anyhow!("Wayloom 配置字段无效"))?
        } else {
            let mut p = clash::convert(&doc, policy == Template::Original, &mut issues)?;
            if policy == Template::Original
                && !req.refresh
                && req.mode.is_none()
                && let Some(mode) = doc.get("mode")
            {
                match mode.as_str().map(str::to_ascii_lowercase).as_deref() {
                    Some("direct") => p.mode = RoutingMode::Direct,
                    Some("global") => p.mode = RoutingMode::Global,
                    Some("rule") => p.mode = RoutingMode::Rule,
                    _ => issues.push("Clash 代理模式需要 rule、global 或 direct".into()),
                }
            }
            p
        };
        p.rule_pack.clone_from(&current.rule_pack);
        p.stabilize_service_rules();
        // 订阅和 Clash 文件只提供自己的节点与规则。完整的本地 Wayloom 备份可恢复服务规则。
        if req.refresh
            || req.url.is_some()
            || !native
            || p.service_rules.is_none()
        {
            p.service_rules.clone_from(&current.service_rules);
        }
        let explicit_selection = native && p.selected.is_some() && !req.refresh;
        if native { p.upgrade_service_policy(); }
        let empty_refresh = (req.refresh || req.url.is_some())
            && p.nodes.is_empty()
            && current
                .subscription
                .as_ref()
                .is_some_and(|sub| current.nodes.iter().any(|n| sub.nodes.contains(&n.tag)));
        p.subscription = None;
        if req.url.is_some() || req.refresh {
            // 订阅作者的优先规则属于基础规则，随该来源一起替换。
            p.routes.ordinary = p.routes.ordered().cloned().collect();
            p.routes.personal.clear();
            p.routes.internal.clear();
            p.routes.system.clear();
        }
        let needs_fallback_template =
            policy == Template::Original && was_nodes_only && p.mode.is_rule();
        let has_service_routes = current.service_groups.is_some() && {
            current.service_rules.iter().flatten().any(|r| {
                let service = current.service_id(&r.outbound);
                current.service_default(service).is_some()
                    || current.service_pin(service).is_some_and(|tag| {
                        p.is_service_outlet(tag)
                            || (req.refresh
                                && current
                                    .subscription
                                    .as_ref()
                                    .is_some_and(|s| !s.nodes.contains(tag) && !s.groups.contains(tag))
                                && current.is_service_outlet(tag))
                    })
            })
        };
        if req.refresh && policy == Template::Services {
            // 节点订阅只更新成员，分类、模板及兜底继续由本地配置管理。
            p.routes.ordinary.clone_from(&current.routes.ordinary);
        } else if needs_fallback_template && has_service_routes {
            if !req.refresh {
                p.selected = None;
                use_service_groups(&mut p);
            }
        } else if policy != Template::Original || needs_fallback_template {
            let template = if needs_fallback_template {
                Template::Basic
            } else {
                policy
            };
            if template == Template::Services && !native {
                // Clash 的默认出口由转换器推导，服务模板择组优先，再择公网节点。
                p.selected = None;
            }
            let result = if empty_refresh {
                template_draft(&mut p, template)
            } else {
                template_rules(&mut p, template)
            };
            if let Err(e) = result {
                issues.push(e.to_string());
            }
            if needs_fallback_template && current.service_groups.is_some() {
                // 基础模板使用 selected 兜底，同时保留既有服务出口并按个人组、公网节点的顺序选择。
                p.service_groups = Some(BTreeMap::new());
                p.selected = None;
            }
        }
        if req.refresh {
            // 是否启用内置分流属于用户设置，独立于订阅的转换模板。
            p.service_groups = current.service_groups.as_ref().map(|_| BTreeMap::new());
            if !native && p.service_groups.is_some() {
                p.selected = None;
            }
            // 保留本地的局域网直连规则和模板，已有的系统规则优先。
            let keep_generated_template = current.routes.system.is_empty()
                && !p.routes.system.is_empty()
                && needs_fallback_template;
            if !keep_generated_template {
                p.routes.system.clone_from(&current.routes.system);
            }
        } else if req.url.is_some()
            && policy == Template::Original
            && (!was_nodes_only || !current.routes.system.is_empty())
        {
            p.routes.system.clone_from(&current.routes.system);
        }
        p.tun = current.tun;
        p.system_proxy = current.system_proxy;
        p.mixed_port = current.mixed_port;
        p.api_port = current.api_port;
        p.dns = current.dns.clone();
        p.lan_probe_domains.clone_from(&current.lan_probe_domains);
        p.real_ip_domains.clone_from(&current.real_ip_domains);
        p.tun_checks = current.tun_checks.clone();
        for rule in current.routes.personal.iter().rev() {
            if !p.routes.personal.contains(rule) {
                p.routes.personal.insert(0, rule.clone());
            }
        }
        let upstream_nodes = p.nodes.iter().map(|n| n.tag.clone()).collect();
        let upstream_groups = p.groups.iter().map(|g| g.tag.clone()).collect();
        let inherit_service_choices = p.service_groups.is_some()
            && (req.refresh || policy == Template::Services || was_nodes_only);
        let local_fallback = req.refresh
            && current.subscription.as_ref().is_some_and(|s| s.local_fallback);
        // 本地模板的默认出口与是否启用服务分类无关。首次从作者规则切到纯节点时仍生成基础模板。
        let inherit_default = local_fallback
            || (req.refresh && policy != Template::Original)
            || (req.refresh && needs_fallback_template
                && (has_service_routes || current.routes.ordinary.is_empty() || !current.routes.system.is_empty()))
            || (inherit_service_choices && (current.service_policy.is_some() || policy == Template::Services));
        if inherit_default {
            p.fallback.clone_from(&current.fallback);
            if inherit_service_choices && current.service_policy.is_some() {
                p.service_policy.clone_from(&current.service_policy);
            }
        }
        if !req.refresh {
            // 保留个人规则引用的出口。仅导入节点时，服务分组还需保留用户自己的默认组。
            let mut refs: Vec<_> = current
                .routes
                .personal
                .iter()
                .map(|r| r.outbound.as_str())
                .collect();
            if inherit_service_choices && let Some(pins) = &current.service_groups {
                refs.extend(pins.values().map(String::as_str));
            }
            if inherit_default {
                refs.push(&current.fallback);
                refs.push(current.rule_lookup_outlet());
            }
            if inherit_service_choices
                && !explicit_selection
                && p.groups.is_empty()
                && current
                    .groups
                    .iter()
                    .any(|g| g.tag == current.default_selection())
            {
                refs.push(current.default_selection());
            }
            let mut seen = HashSet::new();
            while let Some(tag) = refs.pop() {
                if !seen.insert(tag) {
                    continue;
                }
                if current
                    .subscription
                    .as_ref()
                    .is_some_and(|s| s.nodes.iter().chain(&s.groups).any(|t| t == tag))
                {
                    continue;
                }
                if let Some(node) = current.nodes.iter().find(|n| n.tag == tag) {
                    if let Some(incoming) = p.nodes.iter().find(|n| n.tag == tag) {
                        if incoming.endpoint_key()? != node.endpoint_key()? {
                            issues.push(format!("个人规则引用的节点 {tag} 与导入端点冲突"));
                        }
                    } else {
                        p.nodes.push(node.clone());
                    }
                }
                if let Some(group) = current.groups.iter().find(|g| g.tag == tag) {
                    if let Some(incoming) = p.groups.iter().find(|g| g.tag == tag) {
                        if incoming.outbounds != group.outbounds {
                            issues.push(format!("个人规则引用的出口组 {tag} 与导入成员冲突"));
                        }
                    } else {
                        p.groups.push(group.clone());
                    }
                    refs.extend(group.outbounds.iter().map(String::as_str));
                }
            }
        }
        if req.refresh {
            let source = current.subscription.as_ref().context("尚未保存订阅")?;
            for n in current
                .nodes
                .iter()
                .filter(|n| !source.nodes.contains(&n.tag))
            {
                if p.nodes.iter().any(|v| v.tag == n.tag) {
                    issues.push(format!("本地节点 {} 与订阅重名", n.tag));
                } else {
                    p.nodes.push(n.clone());
                }
            }
            for g in &current.groups {
                if !source.groups.contains(&g.tag) {
                    p.groups.push(g.clone());
                } else if let Some(new) = p
                    .groups
                    .iter_mut()
                    .find(|v| v.tag == g.tag && v.outbounds.contains(&g.selected))
                {
                    new.selected = g.selected.clone();
                }
            }
            p.mode = current.mode;
            if let Some(t) = &current.selected
                && (t == "direct"
                    || p.nodes.iter().any(|n| &n.tag == t)
                    || p.groups.iter().any(|g| &g.tag == t))
            {
                p.selected = Some(t.clone());
            }
        }
        // 同名出口组可能已换成飞连成员。合并本机节点后再检查，兼容旧配置中的 selected。
        if (req.refresh || inherit_default)
            && current.fallback == p.fallback
            && current.is_service_outlet(&current.fallback)
            && !p.is_service_outlet(&p.fallback)
        {
            issues.push(format!("规则默认出口 {} 已失效或包含飞连节点，请重新选择", p.fallback));
        }
        if let Some(mode) = req.mode {
            p.mode = mode;
        } else if !req.refresh && policy != Template::Original {
            p.mode = RoutingMode::Rule;
        }
        if inherit_service_choices {
            // 刷新后重新核对组成员，避免服务流量跟随被换成飞连的成员。
            let mut pins = p.service_groups.take().unwrap();
            if inherit_default && current.service_policy.is_some() {
                // 本机没有固定出口也是一个选择，订阅中的固定值不能覆盖它。
                pins.clear();
            } else if req.refresh {
                pins.retain(|_, tag| p.is_service_outlet(tag));
            }
            for (name, tag) in current.service_groups.iter().flatten() {
                if p.is_service_outlet(tag) || p.is_preserved_outlet(tag) {
                    pins.insert(name.clone(), tag.clone());
                }
            }
            p.service_groups = Some(pins);
            p.initialize_service_policy();
            let selected = current.default_selection();
            if !explicit_selection
                && (p.groups.iter().any(|g| g.tag == selected)
                    || (current.selected.is_some()
                        && (selected == "direct" || p.nodes.iter().any(|n| n.tag == selected))))
            {
                p.selected = Some(selected.into());
            }
        }
        let id = if let Some(url) = &req.url {
            ensure!(valid_url(url), "订阅地址必须使用 HTTPS");
            Some(format!("{:x}", Sha256::digest(url.as_bytes())))
        } else if req.refresh {
            current.subscription.as_ref().map(|s| s.id.clone())
        } else {
            None
        };
        if let Some(id) = id {
            p.subscription = Some(Subscription {
                id,
                url: req
                    .url
                    .clone()
                    .or_else(|| current.subscription.as_ref()?.url.clone()),
                updated: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
                nodes: upstream_nodes,
                groups: upstream_groups,
                template: policy,
                local_fallback,
            });
        }
        if let Err(e) = self.validate_personal_with_corp(&p) {
            issues.push(e.to_string());
        }
        let existing: BTreeMap<_, _> = current.nodes.iter().map(|n| (n.tag.as_str(), n)).collect();
        let mut missing = Vec::new();
        let mut supplied = 0;
        for n in &mut p.nodes {
            if !n.requires_secret() || n.password.as_ref().is_some_and(|v| !v.is_empty()) {
                continue;
            }
            let account = n.endpoint_key()?;
            // 只有端点、协议和认证身份完全相同时才可沿用个人配置中的密码。
            if let Some(previous) = existing.get(n.tag.as_str())
                && previous.endpoint_key()? == account
                && let Some(value) = previous.password.as_ref().filter(|v| !v.is_empty())
            {
                n.password = Some(value.clone());
            } else if let Some(value) = req.credentials.get(&account).filter(|v| !v.is_empty()) {
                n.password = Some(value.clone());
                supplied += 1;
            } else {
                missing.push(
                    json!({"tag":n.tag,"server":n.server,"port":n.port,"username":n.username,
                    "account":account,"protocol":n.protocol}),
                );
            }
        }
        if !missing.is_empty() {
            issues.push("请补全以下端点的密码或 UUID 后重新预览".into());
        }
        Ok(Candidate {
            profile: p,
            issues,
            empty_refresh,
            format: if native { "Wayloom JSON" } else { "Clash YAML" },
            base,
            missing,
            supplied,
        })
    }

    pub fn preview_import(&self, req: &ImportRequest) -> Result<Value> {
        let mut c = self.import_candidate(req)?;
        // 预览只在内存中展开公司清单，统计和内核校验使用同一份候选配置。
        if let Err(e) = Self::overlay_corp(&mut c.profile, &self.corp_path()) {
            c.issues.push(format!("读取内网规则失败：{e:#}"));
        }
        if c.issues.is_empty()
            && let Err(e) = self.check_import_profile(&c.profile)
        {
            c.issues.push(format!("内核校验失败：{e}"));
        }
        let resolved = match c.profile.with_services() {
            Ok(resolved) => resolved,
            Err(error) => {
                if c.issues.is_empty() {
                    c.issues.push(error.to_string());
                }
                std::borrow::Cow::Borrowed(&c.profile)
            }
        };
        let fallback = resolved.effective_fallback();
        let (live_member, live_note) = if fallback == "selected" {
            // 候选与运行配置可能来自不同订阅，分别用各自的快照取得成员名称。
            match self.import_live_selection() {
                Ok(name) => (Some(name), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            }
        } else {
            (None, None)
        };
        let effective = if c.profile.mode.is_rule() {
            resolved.routes.ordered().count()
        } else {
            0
        };
        Ok(
            json!({"format":c.format,"base":c.base,"nodes":c.profile.nodes.len(),"groups":resolved.groups.len(),
            "mode":c.profile.mode,"effective_rules":effective,"rules":resolved.routes.ordinary.len(),"local_rules":c.profile.routes.personal.len(),
            "internal_rules":resolved.routes.internal.len(),"system_rules":resolved.routes.system.len(),
            "fallback":outlet_label(&resolved,fallback),
            "selection_default":(fallback == "selected").then(||outlet_label(&resolved,resolved.default_selection())),
            "selection_live":live_member,"selection_note":live_note,
            "empty_refresh":c.empty_refresh,"names":c.profile.nodes.iter().take(12).map(|n|outlet_label(&c.profile,&n.tag)).collect::<Vec<_>>(),"issues":c.issues,"missing":c.missing}),
        )
    }
    #[cfg(not(windows))]
    fn check_import_profile(&self, profile: &Profile) -> Result<()> {
        profile.validate()?;
        self.check_snapshot(&self.unresolved_snapshot(profile.clone())?)
    }
    #[cfg(not(windows))]
    fn import_live_selection(&self) -> Result<String> {
        let (active, state, _) = self.selection_context()?;
        live_selected_label(&active.profile, &state)
    }
    #[cfg(not(windows))]
    pub fn apply_import(&self, req: ImportRequest) -> Result<String> {
        Change::Import(req).submit()
    }
    fn validated_import(&self, req: &ImportRequest, text: String) -> Result<Candidate> {
        let c = self.import_candidate_from(req, text)?;
        ensure!(c.issues.is_empty(), "无法应用：{}", c.issues.join("、"));
        if !req.credentials.is_empty() {
            ensure!(req.base.is_some(), "补录凭据前请先预览端点");
            ensure!(
                c.supplied == req.credentials.len(),
                crate::desktop::Failure::new("endpoint_changed", "凭据端点已变化，请重新预览")
            );
        }
        Ok(c)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn imported_profile(&self, req: &ImportRequest) -> Result<Profile> {
        self.imported_profile_from(req, self.profile_text()?)
    }

    fn imported_profile_from(&self, req: &ImportRequest, text: String) -> Result<Profile> {
        let c = self.validated_import(req, text)?;
        ensure!(
            !c.empty_refresh || (req.confirm_empty && req.base.is_some()),
            "订阅返回了空节点列表。请预览并确认移除原订阅节点后再应用"
        );
        Ok(c.profile)
    }

    #[cfg(windows)]
    pub fn import_draft_to(&self, req: &ImportRequest, path: &std::path::Path) -> Result<()> {
        let c = self.validated_import(req, self.profile_text()?)?;
        crate::private_write(
            path,
            &serde_json::to_vec(&json!({
                "text": serde_json::to_string_pretty(&c.profile)?, "empty_refresh": c.empty_refresh, "base": c.base
            }))?,
        )
    }

    #[cfg(not(windows))]
    pub(super) fn apply_import_locked(&self, req: ImportRequest) -> Result<String> {
        let files = self.stored_files()?;
        let profile = self.imported_profile_from(&req, files.resolved_personal()?)?;
        self.apply_profile(
            &files,
            profile,
            if req.refresh {
                ApplyMode::Refresh
            } else {
                ApplyMode::Apply
            },
            true,
        )
    }
}

pub fn valid_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|s| !s.split(['/', '?', '#']).next().unwrap_or("").is_empty())
        && !url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\\'))
}

pub(super) fn empty_profile() -> Result<Profile> {
    let mut p: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
    p.service_groups = None;
    Ok(p)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::private_write;

    fn controller(dir: &std::path::Path, profile: &Profile) -> Result<Controller> {
        let c = Controller::in_directory(dir);
        private_write(c.profile_location(), &serde_json::to_vec(profile)?)?;
        private_write(&c.path("token"), b"0123456789abcdef0123456789abcdef")?;
        Ok(c)
    }
    fn request(data: &str) -> ImportRequest {
        ImportRequest {
            data: data.into(),
            mode: None,
            url: None,
            base: None,
            refresh: false,
            confirm_empty: false,
            source_id: None,
            credentials: BTreeMap::new(),
            template: Template::Original,
        }
    }

    #[test]
    fn fresh_nodes_only_subscription_uses_proxy_and_keeps_lan_direct() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &serde_json::from_str(DEFAULT_PROFILE)?)?;
        let mut req = request(
            "proxies: [{name: corplink, type: socks5, server: 127.0.0.1, port: 1080}, {name: west, type: socks5, server: 192.0.2.2, port: 1080}]",
        );
        req.url = Some("https://sub.test/nodes".into());
        let preview = c.preview_import(&req)?;
        assert_eq!(preview["issues"], json!([]));
        let p = c.imported_profile(&req)?;
        assert_eq!(p.default_selection(), "west");
        assert!(p.routes.system.contains(&Rule::lan_addresses()));
        let config = c.snapshot(p)?.render_in(dir.path())?;
        assert_eq!(config["route"]["final"], "selected");
        assert!(
            config["outbounds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["tag"] == "selected" && o["default"] == "west")
        );
        Ok(())
    }

    #[test]
    fn nodes_only_refresh_preserves_the_local_final_and_previews_the_expanded_outlet() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &serde_json::from_str(DEFAULT_PROFILE)?)?;
        let mut req = request(
            "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}, {name: Other, type: socks5, server: 192.0.2.2, port: 1080}]",
        );
        req.url = Some("https://sub.test/nodes".into());
        let mut current = c.imported_profile(&req)?;
        assert_eq!(current.fallback, "selected");
        current.rule_pack = Some(crate::rule_data::test_selection());
        let rules = serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?;
        current = crate::edit::PanelEdit::ImportSystemRules(rules)
            .merge(&serde_json::to_string(&current)?)?;
        req.url = None;
        req.refresh = true;
        req.source_id = current.subscription.as_ref().map(|s| s.id.clone());
        req.data = req.data.replace("192.0.2.1,", "192.0.2.3,");
        for (base_final, other) in [("selected", ""), ("selected", "west"), ("direct", "west")] {
            current.fallback = base_final.into();
            current.service_policy = None;
            let pins = current.service_groups.as_mut().unwrap();
            if other.is_empty() { pins.remove("Other"); } else { pins.insert("Other".into(), other.into()); }
            private_write(c.profile_location(), &serde_json::to_vec(&current)?)?;
            let preview = c.preview_import(&req)?;
            assert_eq!(preview["issues"], json!([]));
            let next = c.imported_profile(&req)?;
            assert_eq!(next.nodes[0].server, "192.0.2.3");
            assert_eq!(next.fallback, if other.is_empty() { base_final } else { other });
            let resolved = next.with_services()?;
            assert!(
                resolved
                    .routes
                    .system
                    .iter()
                    .any(|r| r.domain_suffix.iter().any(|domain| domain == "grok.com")
                        && (r.outbound == base_final || resolved.groups.iter().any(|g| g.tag == r.outbound && g.selected == base_final)))
            );
            if other.is_empty() {
                assert_eq!(resolved.effective_fallback(), "selected");
                assert_eq!(preview["fallback"], "selected");
                assert_eq!(preview["selection_default"], "west");
            } else {
                assert_eq!(resolved.effective_fallback(), "west");
                assert_eq!(preview["fallback"], "west");
                assert!(
                    preview["selection_default"].is_null() && preview["selection_live"].is_null()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn refresh_keeps_a_saved_default_without_service_groups() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for template in [Template::Basic, Template::China, Template::Original] {
            let c = controller(dir.path(), &empty_profile()?)?;
            let mut req = request(
                "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}]\nrules: ['MATCH,west']",
            );
            req.url = Some("https://sub.test/list".into());
            req.template = template;
            let imported = c.imported_profile(&req)?;
            assert!(imported.service_groups.is_none());
            let edit: crate::edit::PanelEdit = serde_json::from_value(json!({"changes":{"final":"direct"}}))?;
            let saved = edit.merge(&serde_json::to_string(&imported)?)?;
            private_write(c.profile_location(), &serde_json::to_vec(&saved)?)?;
            req.url = None;
            req.source_id = saved.subscription.map(|s| s.id);
            req.refresh = true;
            assert_eq!(c.imported_profile(&req)?.fallback, "direct");
        }
        Ok(())
    }

    #[test]
    fn refresh_rejects_a_default_group_that_now_routes_through_corplink() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut profile = empty_profile()?;
        profile.service_rules = Some(serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?);
        let c = controller(dir.path(), &profile)?;
        let mut req = request(
            "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}, {name: corplink, type: socks5, server: 127.0.0.1, port: 1080}]\nproxy-groups: [{name: G, type: select, proxies: [west]}]",
        );
        req.template = Template::Services;
        req.url = Some("https://sub.test/nodes".into());
        let mut saved = c.imported_profile(&req)?;
        saved.fallback = "G".into();
        private_write(c.profile_location(), &serde_json::to_vec(&saved)?)?;
        req.url = None;
        req.source_id = saved.subscription.map(|s| s.id);
        req.refresh = true;
        assert_eq!(c.imported_profile(&req)?.fallback, "G");
        req.data = req.data.replace("[west]", "[corplink]");
        let preview = c.preview_import(&req)?;
        assert!(preview["issues"].to_string().contains("规则默认出口 G"));
        assert!(c.imported_profile(&req).is_err());
        Ok(())
    }

    #[test]
    fn empty_subscription_refresh_requires_confirmation_for_the_previewed_revision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut profile = empty_profile()?;
        profile.rule_pack = Some(crate::rule_data::test_selection());
        profile.service_rules = Some(serde_json::from_str(
            crate::config::PUBLISHED_SERVICE_RULES.as_str(),
        )?);
        let c = controller(dir.path(), &profile)?;
        let mut req =
            request("proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}]");
        req.template = Template::Services;
        req.url = Some("https://sub.test/nodes".into());
        let original = c.imported_profile(&req)?;
        let saved = serde_json::to_string(&original)?;
        private_write(c.profile_location(), saved.as_bytes())?;
        req.url = None;
        req.source_id = original.subscription.map(|s| s.id);
        req.refresh = true;
        req.data = "proxies: []".into();
        let preview = c.preview_import(&req)?;
        assert_eq!(preview["empty_refresh"], true);
        assert_eq!(preview["issues"], json!([]));
        req.base = Some(preview["base"].as_str().unwrap().into());
        assert!(c.imported_profile(&req).is_err());
        assert_eq!(c.profile_text()?, saved);
        req.confirm_empty = true;
        assert!(c.imported_profile(&req)?.nodes.is_empty());
        req.base = Some("old".into());
        assert!(c.imported_profile(&req).is_err());
        Ok(())
    }

    #[test]
    fn nodes_only_refresh_creates_lan_fallback_and_retains_an_existing_system_template()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let nodes = "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}]";
        let mut req = request(&format!(
            "{nodes}\nrules: ['DOMAIN,site.test,west','MATCH,DIRECT']"
        ));
        req.url = Some("https://sub.test/list".into());
        let mut first = c.imported_profile(&req)?;
        assert!(first.routes.system.is_empty() && !first.routes.ordinary.is_empty());
        req.source_id = first.subscription.as_ref().map(|s| s.id.clone());
        req.url = None;
        req.refresh = true;
        req.data = nodes.into();
        private_write(c.profile_location(), &serde_json::to_vec(&first)?)?;
        let next = c.imported_profile(&req)?;
        assert_eq!(next.fallback, "selected");
        assert!(next.routes.ordinary.is_empty());
        assert!(next.routes.system.iter().any(|r| r.outbound == "direct" && r.domain_suffix.iter().any(|s| s == "home.arpa")));
        assert!(next.routes.system.contains(&Rule::lan_addresses()));
        first.routes.system =
            serde_json::from_value(json!([{"domain":["custom.test"], "outbound":"direct"}]))?;
        private_write(c.profile_location(), &serde_json::to_vec(&first)?)?;
        assert!(c.imported_profile(&req)?.routes.system == first.routes.system);
        Ok(())
    }

    #[test]
    fn preview_counts_the_sidecar_rules_that_will_reach_the_kernel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let req = request(
            "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}]\nrules: ['DOMAIN,site.test,west','MATCH,DIRECT']",
        );
        let before = c.preview_import(&req)?;
        assert_eq!(before["issues"], json!([]));
        private_write(&c.corp_path(), br#"{"domain_suffix":["corp.test"],"ip_cidr":[],"direct_domain_suffix":["public.test"]}"#)?;
        let after = c.preview_import(&req)?;
        assert_eq!(after["issues"], json!([]));
        assert_eq!(after["internal_rules"], 3);
        assert_eq!(
            after["effective_rules"],
            before["effective_rules"].as_u64().unwrap() + 3
        );
        assert!(c.imported_profile(&req)?.routes.internal.is_empty());
        Ok(())
    }

    #[test]
    fn original_subscription_refresh_keeps_local_services_on_node_name_collision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let mut req = request(
            "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}]\nrules: ['DOMAIN,original.test,west', 'MATCH,DIRECT']",
        );
        req.url = Some("https://sub.test/nodes".into());
        let mut current = c.imported_profile(&req)?;
        current.service_groups = Some(BTreeMap::from([("Models".into(), "west".into())]));
        current.service_rules = Some(serde_json::from_value(
            json!([{"domain":["system.test"],"outbound":"Models"}]),
        )?);
        current.routes.personal =
            serde_json::from_value(json!([{"domain":["mine.test"],"outbound":"Models"}]))?;
        private_write(c.profile_location(), &serde_json::to_vec(&current)?)?;
        req.refresh = true;
        req.url = None;
        req.source_id = current.subscription.map(|s| s.id);
        req.data = req
            .data
            .replace(
                "}]",
                "}, {name: Models, type: socks5, server: 192.0.2.2, port: 1080}]",
            )
            .replace("original.test,west", "original.test,Models");
        let next = c.imported_profile(&req)?;
        assert_eq!(next.service_groups, current.service_groups);
        assert!(next.service_rules == current.service_rules);
        assert_eq!(next.routes.personal[0].outbound, "service:Models");
        let rendered = next.with_services()?;
        assert_eq!(rendered.routes.personal[0].outbound, "wayloom-Models-1");
        assert_eq!(rendered.routes.ordinary[0].outbound, "Models");
        Ok(())
    }

    #[test]
    fn nodes_only_original_preserves_mode_and_service_template_skips_inferred_corp() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut profile: Profile = serde_json::from_str(DEFAULT_PROFILE)?;
        let c = controller(dir.path(), &profile)?;
        let public = "proxies: [{name: west, type: socks5, server: 192.0.2.1, port: 1080}]";
        for (name, mode) in [
            ("global", RoutingMode::Global),
            ("direct", RoutingMode::Direct),
        ] {
            let p = c.imported_profile(&request(&format!("mode: {name}\n{public}")))?;
            assert!(p.mode == mode);
            assert_eq!(
                p.effective_fallback(),
                if name == "global" { "west" } else { "direct" }
            );
        }
        let mut req = request(
            "proxies: [{name: corplink, type: socks5, server: 127.0.0.1, port: 1080}, {name: west, type: socks5, server: 192.0.2.1, port: 1080}]",
        );
        req.template = Template::Services;
        assert!(
            c.preview_import(&req)?["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue
                    .as_str()
                    .is_some_and(|text| text.contains("从 GitLab 导入服务规则")))
        );
        profile.service_rules = Some(serde_json::from_str(
            crate::config::PUBLISHED_SERVICE_RULES.as_str(),
        )?);
        private_write(c.profile_location(), &serde_json::to_vec(&profile)?)?;
        let p = c.imported_profile(&req)?;
        assert_eq!(p.default_selection(), "west");
        let mut native = serde_json::to_value(&p)?;
        native["selected"] = json!("corplink");
        req.data = native.to_string();
        assert_eq!(c.imported_profile(&req)?.default_selection(), "corplink");
        Ok(())
    }

    #[test]
    fn native_backup_keeps_unlayered_rules_below_personal_and_company_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctl = controller(dir.path(), &empty_profile()?)?;
        let mut backup: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        backup.as_object_mut().unwrap().remove("system_rules");
        backup["rules"] = json!([
            {"domain":["company.test"], "outbound":"direct"},
            {"source":"personal", "domain":["mine.test"], "outbound":"direct"}
        ]);
        let restored = ctl.import_candidate(&request(&backup.to_string()))?.profile;
        assert_eq!(restored.routes.ordinary[0].domain, ["company.test"]);
        assert_eq!(restored.routes.personal[0].domain, ["mine.test"]);
        assert_eq!(restored.routes.personal.len(), 1);
        // 直接将相同 JSON 用作磁盘配置时，匹配优先级也必须相同。
        std::fs::write(ctl.profile_location(), backup.to_string())?;
        let disk = ctl.profile()?;
        assert!(disk.routes.personal == restored.routes.personal);
        assert!(disk.routes.ordinary == restored.routes.ordinary);
        Ok(())
    }

    #[test]
    fn restoring_native_service_choices_only_keeps_groups_referenced_by_local_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc["nodes"] = json!([{"tag":"west","server":"192.0.2.1","port":1080}]);
        doc["groups"] = json!([{"tag":"Home","outbounds":["west"],"selected":"west"}]);
        doc["service_groups"] = json!({"Overseas":"Home"});
        let mut current: Profile = serde_json::from_value(doc.clone())?;
        let c = controller(dir.path(), &current)?;
        doc["groups"] = json!([{"tag":"Home","outbounds":["direct"],"selected":"direct"}]);
        doc["service_groups"] = json!({"Overseas":"direct"});
        let req = request(&doc.to_string());
        let restored = c.import_candidate(&req)?;
        assert!(restored.issues.is_empty(), "{:?}", restored.issues);
        assert_eq!(restored.profile.service_groups.unwrap()["Overseas"], "direct");
        assert_eq!(restored.profile.groups[0].outbounds, ["direct"]);

        current.routes.personal = serde_json::from_value(json!([{"domain":["office.test"],"outbound":"Home"}]))?;
        private_write(c.profile_location(), &serde_json::to_vec(&current)?)?;
        assert!(c.import_candidate(&req)?.issues.iter().any(|msg| msg.contains("组 Home 与导入成员冲突")));
        Ok(())
    }

    #[test]
    fn service_import_keeps_the_personal_group_and_resets_removed_subscription_pins() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let mut doc: Value = serde_json::from_str(DEFAULT_PROFILE)?;
        doc["rule_pack"] = json!(crate::rule_data::test_selection());
        doc["service_rules"] = serde_json::from_str(crate::config::PUBLISHED_SERVICE_RULES.as_str())?;
        doc["nodes"] = json!([{"tag":"west","server":"192.0.2.1","port":1080}]);
        doc["groups"] = json!([
            {"tag":"Home","outbounds":["west"],"selected":"west"},
            {"tag":"AI","outbounds":["Home"],"selected":"Home"}
        ]);
        doc["service_groups"] = json!({"Anthropic":"AI"});
        let c = controller(dir.path(), &serde_json::from_value(doc)?)?;
        let mut req =
            request("proxies:\n  - {name: east, type: socks5, server: 192.0.2.2, port: 1080}");
        req.template = Template::Services;
        req.url = Some("https://proxy.example/nodes".into());
        let mut imported = c.import_candidate(&req)?.profile;
        assert_eq!(imported.default_selection(), "Home");
        assert_eq!(imported.service_groups.as_ref().unwrap()["Anthropic"], "AI");
        let upgraded = imported.with_services()?;
        for (name, target) in [("Anthropic", "AI"), ("Mainland", "direct"), ("Overseas", "Home")] {
            assert!(upgraded.groups.iter().any(|g| g.tag == name && g.selected == target));
        }
        imported.select_service("Models", "east".into())?;
        imported.select_service("Overseas", "Home".into())?;
        imported.select_service("大陆网站", "Home".into())?;
        imported.select_service("大陆网站", "west".into())?;
        imported.select_service("大陆网站", "direct".into())?;
        private_write(c.profile_location(), &serde_json::to_vec(&imported)?)?;
        let shown = c.desktop_profile()?;
        assert_eq!(shown["service_entries"][1]["node"], "east");
        let mut refresh =
            request("proxies:\n  - {name: next, type: socks5, server: 192.0.2.3, port: 1080}");
        refresh.refresh = true;
        refresh.source_id = imported.subscription.map(|s| s.id);
        let candidate = c.import_candidate(&refresh)?;
        assert!(candidate.issues.is_empty(), "{:?}", candidate.issues);
        assert_eq!(
            candidate.profile.service_groups.as_ref().unwrap(),
            &BTreeMap::from([
                ("Anthropic".into(), "AI".into()),
                ("Mainland".into(), "direct".into()),
                ("Overseas".into(), "Home".into()),
            ])
        );
        assert_eq!(candidate.profile.default_selection(), "Home");
        c.check_import_profile(&candidate.profile)
    }

    #[test]
    fn previewed_import_persists_and_an_old_receipt_cannot_replace_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let mut req = request(
            "proxies:\n  - {name: imported, type: socks5, server: 127.0.0.1, port: 12080}\nrules:\n  - MATCH,imported",
        );
        let preview = c.preview_import(&req)?;
        assert_eq!(preview["issues"], json!([]));
        req.base = Some(preview["base"].as_str().unwrap().to_owned());
        let _lock = c.lock()?;
        let candidate = c.imported_profile(&req)?;
        // 隔离目录只验收真实内核校验和个人配置事务，系统托管由 launchd 回归覆盖。
        c.with_saved_profile(&c.stored_files()?, Some(&candidate), || c.check())?;
        assert_eq!(c.desktop_profile()?["nodes"][0]["tag"], "imported");
        let saved = c.profile_text()?;
        let conflict = c.imported_profile(&req).err().context("应拒绝旧预览")?;
        assert_eq!(
            crate::desktop::Failure::from_error(&conflict).code,
            "profile_conflict"
        );
        assert_eq!(c.profile_text()?, saved);
        Ok(())
    }

    #[test]
    fn common_clash_protocols_groups_and_rules_pass_the_real_kernel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let req = request(
            r#"
proxies:
  - {name: Socks, type: socks5, server: 127.0.0.1, port: 12340}
  - {name: Web, type: http, tls: true, server: localhost, port: 12341}
  - {name: SS, type: ss, cipher: aes-256-gcm, password: test-pass, server: localhost, port: 12342}
  - {name: Trojan, type: trojan, password: test-pass, server: localhost, port: 12343, network: ws, ws-opts: {path: /web}}
  - {name: Vless, type: vless, uuid: 361699cd-d5b4-4bca-9b6c-c05511b919bd, server: localhost, port: 12344, network: grpc, grpc-opts: {grpc-service-name: test}}
proxy-groups:
  - {name: Choice, type: select, proxies: [Auto, DIRECT]}
  - {name: Auto, type: url-test, proxies: [SS, Trojan, Vless], interval: 300, tolerance: 50}
rules:
  - 'AND,((NETWORK,UDP),(IP-CIDR,192.0.2.0/24,no-resolve)),REJECT'
  - 'DOMAIN-KEYWORD,office,Choice'
  - 'NETWORK,UDP,REJECT'
  - 'MATCH,Choice'
"#,
        );
        let candidate = c.import_candidate(&req)?;
        assert!(candidate.issues.is_empty(), "{:?}", candidate.issues);
        assert_eq!(candidate.profile.routes.ordinary[0].no_resolve, Some(true));
        assert_eq!(
            candidate.profile.routes.ordinary[1].domain_keyword,
            ["office"]
        );
        let preview = c.preview_import(&req)?;
        assert_eq!(preview["nodes"], 5);
        assert_eq!(preview["issues"], json!([]));
        let mut s = c.snapshot(candidate.profile)?;
        let config = s.render_in(dir.path())?;
        assert!(
            config["route"]["rules"]
                .as_array()
                .unwrap()
                .contains(&json!({"network":"udp","action":"reject"}))
        );
        s.profile.rule_pack = Some(crate::rule_data::test_selection());
        template_rules(&mut s.profile, Template::China)?;
        let config = s.render_in(dir.path())?;
        assert!(
            config["route"]["rule_set"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["type"] == "local"
                    && std::path::Path::new(r["path"].as_str().unwrap()).starts_with(dir.path()))
        );
        c.check_snapshot(&s)
    }

    #[test]
    fn clash_import_respects_source_mode_and_user_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let data = "proxies: [{name: web, type: http, server: localhost, port: 9443}]\nrules: ['MATCH,web']";
        for (mode, expected) in [
            ("Direct", RoutingMode::Direct),
            ("GLOBAL", RoutingMode::Global),
            ("rule", RoutingMode::Rule),
        ] {
            let result = c.import_candidate(&request(&format!("{data}\nmode: {mode}")))?;
            assert!(result.issues.is_empty() && result.profile.mode == expected);
        }
        let mut req = request(&format!("{data}\nmode: unknown"));
        assert!(!c.import_candidate(&req)?.issues.is_empty());
        req.mode = Some(RoutingMode::Direct);
        req.url = Some("https://subscription.test/file".into());
        let first = c.import_candidate(&req)?;
        assert!(first.issues.is_empty() && first.profile.mode == RoutingMode::Direct);
        private_write(c.profile_location(), &serde_json::to_vec(&first.profile)?)?;
        req.source_id = first.profile.subscription.as_ref().map(|s| s.id.clone());
        req.mode = None;
        req.refresh = true;
        req.data = format!("{data}\nmode: global");
        let refreshed = c.import_candidate(&req)?;
        assert!(refreshed.issues.is_empty() && refreshed.profile.mode == RoutingMode::Direct);
        req.refresh = false;
        req.template = Template::Basic;
        let templated = c.import_candidate(&req)?;
        assert!(templated.issues.is_empty() && templated.profile.mode == RoutingMode::Rule);
        Ok(())
    }

    #[test]
    fn refresh_keeps_local_settings_rules_and_selected_group_member() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p: Profile =
            serde_json::from_str(include_str!("../../config/sing-box/profile.example.json"))?;
        p.mixed_port = 4777;
        p.real_ip_domains = vec!["printer.test".into(), "+.lab.test".into()];
        let c = controller(dir.path(), &p)?;
        let mut req = request(
            "proxies:\n  - {name: A, type: socks5, server: localhost, port: 4321}\nproxy-groups:\n  - {name: Pick, type: select, proxies: [A, DIRECT]}",
        );
        req.url = Some("https://sub.example/path".into());
        req.template = Template::China;
        let mut first = c.import_candidate(&req)?.profile;
        assert!(first.nodes.iter().any(|n| n.tag == "corplink"));
        assert!(first.routes.personal == p.routes.personal);
        assert_eq!(first.mixed_port, 4777);
        assert_eq!(first.real_ip_domains, p.real_ip_domains);
        first.groups[0].selected = "direct".into();
        first.routes.system[0].label = "当前系统模板".into();
        private_write(c.profile_location(), &serde_json::to_vec(&first)?)?;
        assert_eq!(c.subscription_url(None)?, "https://sub.example/path");
        req.refresh = true;
        req.source_id = first.subscription.as_ref().map(|s| s.id.clone());
        req.url = None;
        req.template = Template::Original;
        let refreshed = c.import_candidate(&req)?;
        assert_eq!(
            refreshed
                .profile
                .subscription
                .as_ref()
                .and_then(|s| s.url.as_deref()),
            Some("https://sub.example/path")
        );
        assert!(refreshed.issues.is_empty());
        assert!(refreshed.profile.routes.personal == p.routes.personal);
        assert_eq!(refreshed.profile.real_ip_domains, p.real_ip_domains);
        assert_eq!(refreshed.profile.groups[0].selected, "direct");
        assert_eq!(refreshed.profile.fallback, "selected");
        assert!(refreshed.profile.routes.system == first.routes.system);
        assert!(
            refreshed
                .profile
                .routes
                .system
                .iter()
                .any(|r| r.rule_set.iter().any(|t| t == "geoip-builtin-cn"))
        );
        req.base = Some("stale".into());
        assert!(
            c.apply_import_locked(req)
                .unwrap_err()
                .to_string()
                .contains("已变化")
        );
        let invalid =
            request("proxy-providers: {company: {type: file}}\nrules: ['RULE-SET,company,DIRECT']");
        assert!(!c.import_candidate(&invalid)?.issues.is_empty());
        Ok(())
    }

    #[test]
    fn preview_describes_the_mode_rules_and_outlet_that_will_run() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut profile = empty_profile()?;
        profile.nodes = serde_json::from_value(
            json!([{"tag":"proxy", "label":"候选节点", "server":"127.0.0.1","port":12345}]),
        )?;
        template_rules(&mut profile, Template::Basic)?;
        profile.mode = RoutingMode::Direct;
        profile.rule_pack = Some(crate::rule_data::test_selection());
        let c = controller(dir.path(), &profile)?;
        let mut req = request(&serde_json::to_string(&profile)?);
        let direct = c.preview_import(&req)?;
        assert_eq!(direct["mode"], "direct");
        assert_eq!(direct["effective_rules"], 0);
        assert_eq!(direct["fallback"], "直连");
        assert!(direct["selection_default"].is_null());
        req.template = Template::China;
        let china = c.preview_import(&req)?;
        assert_eq!(china["issues"], json!([]));
        assert_eq!(china["mode"], "rule");
        assert_eq!(china["effective_rules"], 3);
        assert_eq!(china["fallback"], "selected");
        assert_eq!(china["selection_default"], "候选节点");
        assert!(china["selection_live"].is_null() && china["selection_note"].is_string());
        let state = json!({"proxies":{"selected":{"now":"direct"}}});
        assert_eq!(live_selected_label(&profile, &state)?, "直连");
        req.mode = Some(RoutingMode::Global);
        let global = c.preview_import(&req)?;
        assert_eq!(global["mode"], "global");
        assert_eq!(global["effective_rules"], 0);
        assert_eq!(global["fallback"], "候选节点");
        assert!(global["selection_default"].is_null());
        Ok(())
    }

    #[test]
    fn subscription_status_tracks_persisted_source_without_disclosing_url() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        assert!(c.subscription_status()?.is_null());
        let mut req = request("proxies: [{name: web, type: http, server: localhost, port: 9443}]");
        for url in ["https://example.test/a", "https://example.test/b"] {
            req.url = Some(url.into());
            let mut p = c.import_candidate(&req)?.profile;
            let s = p.subscription.as_mut().unwrap();
            s.updated = 100;
            s.template = Template::China;
            p.mode = RoutingMode::Direct;
            private_write(c.profile_location(), &serde_json::to_vec(&p)?)?;
            let id = format!("{:x}", Sha256::digest(url.as_bytes()));
            assert_eq!(c.subscription_status()?, json!({"id":id,"updated":100}));
            let mut refresh = request(&req.data);
            refresh.refresh = true;
            refresh.source_id = Some(id);
            assert_eq!(c.preview_import(&refresh)?["mode"], "direct");
        }
        Ok(())
    }

    #[test]
    fn clash_checks_transport_options_even_when_replacing_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let mut req = request(
            "proxies: [{name: web, type: http, server: localhost, port: 9443, tls: 'true'}]\nrules: ['PROCESS-NAME,app,web']",
        );
        assert!(!c.import_candidate(&req)?.issues.is_empty());
        req.template = Template::Basic;
        let candidate = c.import_candidate(&req)?;
        assert!(candidate.issues.is_empty());
        assert_eq!(
            c.snapshot(candidate.profile)?.render()?["outbounds"][1]["tls"]["enabled"],
            true
        );
        for (before, after) in [
            ("'true'", "maybe"),
            ("type: http", "type: socks5"),
            ("type: http", "type: direct, interface-name: en1"),
        ] {
            let mut bad = request(&req.data.replace(before, after));
            bad.template = Template::China;
            assert!(!c.import_candidate(&bad)?.issues.is_empty(), "{after}");
        }
        Ok(())
    }

    #[test]
    fn clash_resolves_address_rules_in_order_with_a_remote_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let prefix = "proxies: [{name: web, type: http, server: localhost, port: 9443}]\n";
        for condition in ["IP-CIDR,192.0.2.0/24", "GEOIP,CN"] {
            for (suffix, should_resolve) in [("", true), (",no-resolve", false)] {
                let req = request(&format!(
                    "{prefix}rules: ['{condition},DIRECT{suffix}', 'DOMAIN,example.test,web', 'MATCH,web']"
                ));
                let cnd = c.import_candidate(&req)?;
                assert!(cnd.issues.is_empty());
                let config = c.snapshot(cnd.profile)?.render_in(dir.path())?;
                let rules = config["route"]["rules"].as_array().unwrap();
                assert_eq!(rules[0]["action"] == "resolve", should_resolve);
                if should_resolve {
                    assert_eq!(rules[0]["network"], "tcp");
                    assert_eq!(rules[1]["network"], "udp");
                    assert_eq!(rules[2]["outbound"], "direct");
                    assert!(rules[0].get("rules").is_none());
                } else {
                    assert!(!rules.iter().any(|r| r["action"] == "resolve"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn remote_personal_rules_and_old_endpoints_do_not_survive_a_source_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut local = empty_profile()?;
        local.lan_probe_domains = vec!["printer.mine.test".into()];
        local.routes.system =
            serde_json::from_value(json!([{"domain":["system.test"],"outbound":"direct"}]))?;
        local.routes.personal =
            serde_json::from_value(json!([{"domain":["mine.test"],"outbound":"direct"}]))?;
        let c = controller(dir.path(), &local)?;
        let corporate = br#"{"domain_suffix":[],"ip_cidr":[],"direct_domain_suffix":["intranet.test"]}"#;
        private_write(&c.corp_path(), corporate)?;
        let mut remote = empty_profile()?;
        remote.lan_probe_domains = vec!["provider.test".into()];
        remote.nodes = serde_json::from_value(json!([{"tag":"a","server":"a.test","port":1080}]))?;
        remote.routes.personal =
            serde_json::from_value(json!([{"domain":["provider.test"],"outbound":"a"}]))?;
        let mut req = request(&serde_json::to_string(&remote)?);
        req.url = Some("https://a.test/feed".into());
        let first = c.import_candidate(&req)?.profile;
        assert_eq!(first.lan_probe_domains, local.lan_probe_domains);
        assert!(first.routes.personal == local.routes.personal);
        assert!(first.routes.ordinary == remote.routes.ordered().cloned().collect::<Vec<_>>());
        assert!(first.routes.internal.is_empty());
        assert!(first.routes.system == local.routes.system);
        private_write(c.profile_location(), &serde_json::to_vec(&first)?)?;
        req.source_id = first.subscription.as_ref().map(|s| s.id.clone());
        remote.routes.personal.clear();
        req.data = serde_json::to_string(&remote)?;
        req.url = None;
        req.refresh = true;
        let refreshed = c.import_candidate(&req)?;
        assert_eq!(refreshed.profile.lan_probe_domains, local.lan_probe_domains);
        assert!(refreshed.profile.routes.ordinary.is_empty() && refreshed.issues.is_empty());
        assert!(refreshed.profile.routes.personal == local.routes.personal);
        assert!(refreshed.profile.routes.internal.is_empty());
        assert_eq!(std::fs::read(c.corp_path())?, corporate);
        assert!(refreshed.profile.routes.system == local.routes.system);
        let mut other = request("proxies: [{type: http, name: b, server: b.test, port: 80}]");
        other.url = Some("https://b.test/feed".into());
        let changed = c.import_candidate(&other)?;
        assert!(changed.issues.is_empty());
        assert_eq!(changed.profile.nodes.len(), 1);
        assert_eq!(changed.profile.nodes[0].tag, "b");
        private_write(c.profile_location(), &serde_json::to_vec(&changed.profile)?)?;
        assert!(c.preview_import(&req).is_err());
        assert!(c.apply_import_locked(req).is_err());
        Ok(())
    }

    #[test]
    fn sharing_an_authenticated_node_requests_its_password_on_another_mac() -> Result<()> {
        let source = tempfile::tempdir()?;
        let dest = tempfile::tempdir()?;
        let mut profile = empty_profile()?;
        profile.nodes = serde_json::from_value(json!([{
            "tag":"node","server":"proxy.test","port":1080,"username":"user","password":"******"
        }]))?;
        let original = controller(source.path(), &profile)?;
        let other = controller(dest.path(), &empty_profile()?)?;
        let exported = serde_json::to_value(original.shareable_profile()?)?;
        assert!(exported["nodes"][0].get("password").is_none());
        let preview = other.preview_import(&request(&exported.to_string()))?;
        assert_eq!(preview["missing"][0]["tag"], "node");
        let raw = other.import_candidate(&request(&serde_json::to_string(&profile)?))?;
        assert!(raw.missing.is_empty());
        assert_eq!(raw.profile.nodes[0].password.as_deref(), Some("******"));
        Ok(())
    }

    #[test]
    fn missing_native_credential_can_be_supplied_for_the_exact_preview_endpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = controller(dir.path(), &empty_profile()?)?;
        let mut native = empty_profile()?;
        native.nodes = serde_json::from_value(
            json!([{"tag":"entry","protocol":"http","server":"import.example",
            "port":443,"username":"user","options":{"tls":true}}]),
        )?;
        let mut req = request(&serde_json::to_string(&native)?);
        let preview = c.preview_import(&req)?;
        let account = preview["missing"][0]["account"]
            .as_str()
            .context("缺少补录入口")?;
        req.credentials
            .insert(account.into(), "local-test-password".into());
        let filled = c.preview_import(&req)?;
        assert_eq!(filled["issues"], json!([]));
        assert!(!filled.to_string().contains("local-test-password"));
        native.nodes[0].server = "changed.example".into();
        req.data = serde_json::to_string(&native)?;
        assert_ne!(c.preview_import(&req)?["missing"][0]["account"], account);
        Ok(())
    }

    #[test]
    fn importing_a_password_from_profile_requires_the_same_endpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut p = empty_profile()?;
        p.nodes = serde_json::from_value(json!([{"tag":"p","server":"localhost","port":1080,
            "username":"u","password":"only-for-original"}]))?;
        let c = controller(dir.path(), &p)?;
        p.nodes[0].password = None;
        let exact = c.import_candidate(&request(&serde_json::to_string(&p)?))?;
        assert_eq!(
            exact.profile.nodes[0].password.as_deref(),
            Some("only-for-original")
        );
        p.nodes[0].server = "other.example".into();
        let changed = c.import_candidate(&request(&serde_json::to_string(&p)?))?;
        assert!(changed.profile.nodes[0].password.is_none());
        assert_eq!(changed.missing.len(), 1);
        Ok(())
    }
}
