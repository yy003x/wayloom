use crate::{Controller, desktop::curl};
#[cfg(not(windows))]
use crate::desktop::command_input;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::process::Command;

const CORP_FILE: &str = "corplink-rules.json";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CompanySites {
    current: String,
    saved: std::collections::BTreeMap<String, CorpProbe>,
    // 清单已发布、归属尚未切换时，下一次打开不能把新地址归给原企业。
    switching: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_revision: Option<String>,
}

impl CompanySites {
    fn recover(&mut self, text: Option<&str>) -> Result<()> {
        let Some((target, after)) = &self.switching else { return Ok(()) };
        let revision = crate::profile_revision(text.unwrap_or_default());
        let published = if &revision == after {
            true
        } else if self.before_revision.as_ref() == Some(&revision) {
            false
        } else {
            // 旧记录没有发布前版本。外部只改共享规则时，也可以根据两端地址判断是否已发布。
            let conflict = "企业切换期间清单被外部修改，无法确认地址归属。已保留归档，请核对并恢复切换前或切换后的地址";
            let rules = CorpRules::parse(text.context(conflict)?).context(conflict)?;
            let old = self.saved.get(&self.current);
            let new = self.saved.get(target);
            let actual = rules.tun_checks.as_ref();
            ensure!(old != new && (actual == old || actual == new), "{conflict}");
            actual == new
        };
        if published {
            self.current = target.clone();
            self.saved.remove(&self.current);
        }
        self.switching = None;
        self.before_revision = None;
        Ok(())
    }
}

fn probe_result(https: bool, exit: i32, timings: &str, trace: &str) -> Result<String> {
    // curl 97 覆盖多种代理错误。仅在明确收到目标建连失败的应答时归因到目标。
    if exit == 97 {
        for line in trace
            .lines()
            .filter(|s| s.starts_with("* ") || s.starts_with("curl: (97) "))
        {
            let line = line.to_ascii_lowercase();
            if line.contains("no authentication method was acceptable")
                || line.contains("user was rejected by the socks5 server")
                || line.contains("socks5 authentication failed")
            {
                bail!("飞连出口认证失败或没有可用的认证方式，请检查本机代理设置");
            }
            if line.contains("complete socks5 connection to ") {
                bail!("飞连出口未能建立目标连接，请检查内网域名、访问权限和 TCP 端口");
            }
        }
        bail!("飞连出口代理协商失败（curl 97），请检查本机代理设置");
    }
    let connected = trace.lines().any(|line| {
        line.starts_with("* ")
            && (line.contains("SOCKS5 request granted")
                || line.contains("SSL connection timeout")
                || line.contains("TLS handshake,"))
    });
    let mut values = timings.split_ascii_whitespace();
    let code = values
        .next()
        .context("缺少 HTTP 探测结果")?
        .parse::<u16>()?;
    let tls = values.next().context("缺少 TLS 探测结果")?.parse::<f64>()? > 0.0;
    let sent = values.next().context("缺少请求阶段信息")?.parse::<f64>()? > 0.0;
    let transport = if https {
        "TCP、TLS 成功"
    } else {
        "TCP 成功"
    };
    let reason = if exit == 28 { "超时" } else { "失败" };
    match exit {
        0 if (200..400).contains(&code) => Ok(format!("{transport}，HTTP {code}")),
        0 => bail!("{transport}，HTTP {code}"),
        7 => bail!("飞连本机出口连接失败，请检查飞连是否已启动"),
        60 => bail!("TCP 成功，TLS 证书校验失败"),
        _ if sent || tls => bail!("{transport}，HTTP 请求{reason}（curl {exit}）"),
        _ if https && (connected || matches!(exit, 35 | 51 | 58 | 59 | 77)) => {
            bail!("TCP 成功，TLS 握手{reason}（curl {exit}）")
        }
        _ if connected => bail!("TCP 成功，HTTP 请求{reason}（curl {exit}）"),
        _ => bail!("飞连出口或目标 TCP 连接{reason}（curl {exit}）"),
    }
}

fn corp_phase(state: &Value) -> Result<&'static str> {
    // macOS 可以单独运行 Colima；Windows 的专用 QEMU 虚拟机本身就是飞连运行环境。
    let running = match state["container"].as_str() {
        Some(container) => matches!(container, "running" | "restarting"),
        None => state["vm"] == "Running",
    };
    Ok(match state["auth"].as_str().unwrap_or("") {
        "ready" => "ready",
        "pending" => "pending",
        "failed" => "failed",
        "connecting" => "connecting",
        "" | "stopped" if running => "connecting",
        "" | "stopped" if state["configured"] == false => "unconfigured",
        "" | "stopped" => "stopped",
        other => bail!("未知的飞连状态 {other}"),
    })
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct CorpEdit {
    base: String,
    text: String,
}

impl Controller {
    pub(crate) fn corp_path(&self) -> std::path::PathBuf {
        self.profile_location().with_file_name(CORP_FILE)
    }

    fn corp_root(&self) -> Result<std::path::PathBuf> {
        Ok(self.profile_location().parent().and_then(|p| p.parent())
            .context("缺少飞连数据目录")?.join("corplink"))
    }

    fn configured_company(&self) -> Result<Option<String>> {
        let root = self.corp_root()?;
        #[cfg(windows)]
        let name = Self::read_corp_text(&root.join("state/company.txt"))?;
        #[cfg(not(windows))]
        let name = {
            let data = std::env::var_os("CORPLINK_DATA_DIR")
                .filter(|path| !path.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| root.join("data"));
            let Some(text) = Self::read_corp_text(&data.join("config.json"))? else { return Ok(None) };
            let config: Value = serde_json::from_str(&text).context("无法读取飞连企业识别码")?;
            config["company_name"].as_str().map(str::to_owned)
        };
        Ok(name.filter(|s| !s.is_empty()))
    }

    // 调用方持有配置锁。清单始终只保存当前企业的地址，域名和网段由所有企业共用。
    pub fn sync_company_probe(&self) -> Result<()> {
        let result = self.sync_company_files();
        #[cfg(not(windows))]
        if let Err(error) = &result {
            self.update_live_company_probe(None)
                .with_context(|| format!("企业地址同步失败（{error:#}），清除旧 TUN 探测目标也失败"))?;
        }
        result
    }

    fn sync_company_files(&self) -> Result<()> {
        let Some(company) = self.configured_company()? else { return Ok(()) };
        let key = crate::profile_revision(&company);
        let path = self.corp_root()?.join("state/company-probes.json");
        let save = |sites: &CompanySites| crate::private_write(&path, &serde_json::to_vec(sites)?);
        let Some(raw) = Self::read_corp_text(&path)? else {
            // 首次使用或升级沿用已配置的地址。
            return save(&CompanySites { current: key, ..Default::default() });
        };
        let mut sites: CompanySites = serde_json::from_str(&raw).context("无法读取企业探测地址归属")?;
        if sites.current == key && sites.switching.is_none() {
            return Ok(());
        }
        let previous = Self::read_corp_text(&self.corp_path())?;
        sites.recover(previous.as_deref())?;
        // 归属不明时不发布新归属，也不触碰旧归档。修复清单后继续同一次切换。
        let mut rules = match previous.as_deref() {
            Some(text) => CorpRules::parse(text).context("企业探测地址待切换，请先修复内网清单")?,
            None => self.embedded_corp_rules()?,
        };
        if sites.current != key {
            let incoming = sites.saved.get(&key).cloned();
            if let Some(probe) = &rules.tun_checks {
                sites.saved.insert(sites.current.clone(), probe.clone());
            } else {
                sites.saved.remove(&sites.current);
            }
            if incoming != rules.tun_checks {
                rules.tun_checks = incoming;
                rules.validate()?;
                let next = rules.file_text()?;
                sites.before_revision = Some(crate::profile_revision(previous.as_deref().unwrap_or_default()));
                sites.switching = Some((key.clone(), crate::profile_revision(&next)));
                save(&sites)?;
                self.replace_corp_text(previous.as_deref(), Some(&next))?;
            } else {
                self.replace_corp_text(previous.as_deref(), previous.as_deref())?;
            }
            sites.current = key;
            sites.saved.remove(&sites.current);
        }
        #[cfg(not(windows))]
        self.update_live_company_probe(rules.tun_checks.map(|v| v.company_url))?;
        sites.switching = None;
        sites.before_revision = None;
        save(&sites)
    }

    pub(crate) fn check_probe_owner(&self) -> Result<()> {
        if let Some(company) = self.configured_company()? {
            let path = self.corp_root()?.join("state/company-probes.json");
            let raw = Self::read_corp_text(&path)?.context("尚未确认企业探测地址归属")?;
            let sites: CompanySites = serde_json::from_str(&raw).context("无法读取企业探测地址归属")?;
            ensure!(sites.current == crate::profile_revision(&company) && sites.switching.is_none(),
                    "企业探测地址正在切换，请刷新飞连状态");
        }
        Ok(())
    }

    // 运行快照可能早于企业切换。网站健康检查只使用当前企业的探测地址。
    pub fn company_probe_url(&self) -> Result<Option<String>> {
        self.check_probe_owner()?;
        let Some(text) = Self::read_corp_text(&self.corp_path())? else { return Ok(None) };
        Ok(CorpRules::parse(&text)?.tun_checks.map(|v| v.company_url))
    }

    // 归属异常只影响企业地址。必须执行企业验收时保留具体错误，其他模式仍可运行。
    pub(crate) fn guard_company_probe(&self, p: &mut crate::Profile) -> Result<()> {
        if let Err(e) = self.check_probe_owner() {
            p.tun_checks.company_url = None;
            if p.tun && p.mode.is_rule() && p.tun_checks.required.iter().any(|v| v == "company") {
                return Err(e);
            }
        }
        Ok(())
    }

    pub(crate) fn read_corp_text(path: &std::path::Path) -> Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    // 配置锁只串行化 Wayloom 的操作。外部编辑器仍可在内核校验或启动期间替换清单。
    pub(crate) fn replace_corp_text(&self, expected: Option<&str>, next: Option<&str>) -> Result<()> {
        use std::io::Write;
        let path = self.corp_path();
        let staged = if let Some(text) = next.filter(|_| expected != next) {
            let mut file = tempfile::NamedTempFile::new_in(path.parent().context("缺少内网规则目录")?)?;
            file.write_all(text.as_bytes())?;
            file.as_file().sync_all()?;
            Some(file)
        } else {
            None
        };
        ensure!(Self::read_corp_text(&path)?.as_deref() == expected,
                "内网规则已被外部修改，请重新读取并合并编辑");
        match staged {
            Some(file) if expected.is_none() => { file.persist_noclobber(path)?; }
            Some(file) => { file.persist(path)?; }
            None if expected != next => std::fs::remove_file(path)?,
            None => {}
        }
        Ok(())
    }

    pub(crate) fn overlay_corp(p: &mut crate::Profile, path: &std::path::Path) -> Result<()> {
        if let Some(text) = Self::read_corp_text(path)? {
            p.set_corp_rules(
                CorpRules::parse(&text).context("读取 corplink-rules.json 失败")?,
            )?;
        }
        Ok(())
    }

    pub(crate) fn validate_personal_with_corp(&self, profile: &crate::Profile) -> Result<()> {
        let mut effective = profile.clone();
        Self::overlay_corp(&mut effective, &self.corp_path())?;
        effective.validate()
    }

    fn embedded_corp_rules(&self) -> Result<CorpRules> {
        let raw = self.personal_text()?;
        let personal: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .context("无法确认个人配置中的内网规则，请先在个人配置编辑器修复 JSON")?;
        CorpRules::from_personal(&personal)
    }

    pub(crate) fn corp_document(&self) -> Result<Value> {
        let path = self.corp_path();
        let stored = Self::read_corp_text(&path)?;
        let exists = stored.is_some();
        let text = match stored {
            Some(text) => text,
            None => self.embedded_corp_rules()?.file_text()?,
        };
        let issue = CorpRules::parse(&text).err().map(|e| e.to_string());
        // 即使两家企业的清单完全相同，也不能把上一家企业的草稿保存到新企业。
        let company = self.configured_company()?;
        let base = crate::profile_revision(&serde_json::to_string(&(&company, &text))?);
        Ok(
            json!({"text":text,"base":base,"company":company,"path":path,"exists":exists,"issue":issue}),
        )
    }

    // 调用方持有配置锁。只有能保留全部匹配条件和动作时才建立独立清单。
    pub fn initialize_corp_document(&self) -> Result<Value> {
        let sync = self.sync_company_probe();
        let mut doc = self.corp_document()?;
        if let Err(e) = sync {
            doc["issue"] = json!(format!("企业地址尚未同步：{e:#}"));
            return Ok(doc);
        }
        if doc["exists"] == false {
            let text = doc["text"].as_str().context("缺少内网规则正文")?;
            CorpRules::parse(text)?;
            self.replace_corp_text(None, Some(text))?;
            doc["exists"] = json!(true);
        }
        Ok(doc)
    }

    // 调用方持有配置锁。先发布清单再删除旧字段，中断后重试时优先保留清单中的地址。
    pub(crate) fn migrate_company_url(&self, personal: &mut Value) -> Result<()> {
        let Some(legacy) = personal.pointer("/tun_checks/company_url") else { return Ok(()) };
        if !legacy.is_null() {
            let stored = Self::read_corp_text(&self.corp_path())?;
            let rules = match stored.as_deref() {
                Some(text) => CorpRules::parse(text),
                None => CorpRules::from_personal(personal),
            };
            // 损坏的清单仍可在规则编辑器修复；此时保留两份文件的原文。
            let Ok(mut rules) = rules else { return Ok(()) };
            if rules.tun_checks.is_none() {
                let Some(url) = legacy.as_str() else { return Ok(()) };
                rules.tun_checks = Some(CorpProbe { company_url: url.to_owned() });
                rules.validate().context("无法迁移企业探测地址，请检查 profile.json 中的 tun_checks.company_url")?;
                self.replace_corp_text(stored.as_deref(), Some(&rules.file_text()?))?;
            }
        }
        ensure!(serde_json::from_str::<Value>(self.personal_text()?.trim_start_matches('\u{feff}'))? == *personal,
                "个人配置已改变，请重新读取");
        Self::retain_personal_checks(personal);
        crate::private_write(self.profile_location(), &serde_json::to_vec_pretty(personal)?)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn prepare_corp_edit(
        &self,
        edit: CorpEdit,
    ) -> Result<(crate::Profile, String, bool)> {
        self.prepare_corp_edit_from(edit, self.profile()?)
    }

    pub(crate) fn prepare_corp_edit_from(
        &self, edit: CorpEdit, mut profile: crate::Profile,
    ) -> Result<(crate::Profile, String, bool)> {
        ensure!(
            self.corp_document()?["base"] == edit.base,
            "内网规则已改变，请重新读取并合并编辑"
        );
        let rules = CorpRules::parse(&edit.text)?;
        let text = rules.file_text()?;
        let had_embedded_rules_or_probe = !profile.routes.internal.is_empty() || profile.tun_checks.company_url.is_some();
        let nodes_before = profile.nodes.len();
        profile.import_corp_rules(rules)?;
        self.guard_company_probe(&mut profile)?;
        let update_profile = had_embedded_rules_or_probe || nodes_before != profile.nodes.len();
        Ok((profile, text, update_profile))
    }

    pub(crate) fn separate_profile_bytes(p: &crate::Profile) -> Result<Vec<u8>> {
        let mut data = serde_json::to_value(p)?;
        data.as_object_mut().unwrap().remove("internal_rules");
        Self::retain_personal_checks(&mut data);
        Ok(serde_json::to_vec_pretty(&data)?)
    }
}

impl Controller {
    pub(crate) fn corplink(&self, action: &str, request: &Value) -> Result<Value> {
        #[cfg(not(windows))]
        crate::desktop::operation_phase("正在检查飞连运行环境")?;
        if action == "corp-probe" {
            if let Some(company) = request["company"].as_str() {
                ensure!(self.configured_company()?.as_deref() == Some(company),
                        "飞连企业已切换，请刷新探测地址");
            }
            self.check_probe_owner()?;
            let url = request["url"].as_str().context("请输入内网站点地址")?;
            if request["automatic"] == true {
                ensure!(self.company_probe_url()?.as_deref() == Some(url),
                        "企业探测地址已改变，请刷新飞连状态");
            }
            crate::validate_latency_url(url)?;
            let input = format!("url = {}\n", serde_json::to_string(url)?);
            let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
            let output = crate::desktop::command_output(
                Command::new(curl()?).args([
                    "-q",
                    "-sSv",
                    "--globoff",
                    "--head",
                    "--noproxy",
                    "",
                    "--proxy",
                    "socks5h://127.0.0.1:1080",
                    "--max-time",
                    "15",
                    "-o",
                    null,
                    "-w",
                    "%{response_code} %{time_appconnect} %{time_pretransfer}",
                    "-K",
                    "-",
                ]),
                input.as_bytes(),
            )?;
            // 只提取连接阶段，不将含地址、请求头或 Cookie 的 curl 跟踪信息传到界面。
            let trace = String::from_utf8_lossy(&output.stderr);
            return Ok(json!(probe_result(
                url.starts_with("https://"),
                output.status.code().context("内网探测已中断")?,
                std::str::from_utf8(&output.stdout)?,
                &trace,
            )?));
        }
        if matches!(action, "corp-stop" | "corp-force-stop") {
            return Ok(json!(self.corp_platform(
                if action == "corp-stop" {
                    "stop"
                } else {
                    "force-stop"
                },
                "",
                request
            )?));
        }
        let status = self.corp_platform("status", "", &json!({}))?;
        let mut state: Value = serde_json::from_str(&status)?;
        #[cfg(not(windows))]
        if state["company"].as_str().is_some_and(|s| !s.is_empty()) {
            let _lock = self.lock()?;
            if let Err(e) = self.sync_company_probe() {
                state["probe_error"] = json!(format!("企业探测地址同步失败：{e:#}"));
            }
        }
        let normalized = corp_phase(&state)?;
        let can_start = matches!(normalized, "stopped" | "unconfigured");
        state["state"] = json!(normalized);
        state["can_start"] = json!(can_start);
        if normalized == "ready" && state["probe_error"].is_null() {
            ensure!(self.configured_company()?.as_deref() == state["company"].as_str(),
                    "飞连企业已切换，请刷新状态");
            match self.company_probe_url() {
                Ok(url) => state["company_url"] = json!(url),
                Err(e) => state["probe_error"] = json!(format!("无法读取企业探测地址：{e}")),
            }
        }
        if action == "corp-status" || (action == "corp-start" && !can_start) {
            return Ok(state);
        }
        if action == "corp-authorize" {
            ensure!(
                normalized == "pending" && state["method"] == "tps",
                "当前没有等待本人确认的授权"
            );
            return Ok(json!(self.corp_platform("authorize", "", request)?));
        }
        let setup = action == "corp-reconfigure" || state["configured"] != true;
        let (command, fields) = if setup {
            let company = request["company"].as_str().unwrap_or("").trim();
            ensure!(
                !company.is_empty() && !company.contains(['\r', '\n']),
                "请输入一行企业识别码"
            );
            let method = request["method"].as_str().unwrap_or("tps");
            ensure!(matches!(method, "password" | "tps"), "未知的授权方式");
            let username = request["username"].as_str().unwrap_or("").trim();
            let password = request["password"].as_str().unwrap_or("");
            if method == "password" {
                ensure!(
                    !username.is_empty() && !password.is_empty(),
                    "请输入企业账号和密码"
                );
            }
            (
                if state["configured"] == true {
                    "reconfigure"
                } else {
                    "init"
                },
                json!({"company":company,"method":method,"username":username,"password":password}),
            )
        } else {
            (
                "start",
                json!({"company":state["company"],"method":state["method"],"username":"","password":""}),
            )
        };
        if let Err(error) = self.corp_platform(command, fields["method"].as_str().unwrap_or("tps"), &fields) {
            // macOS 可能已切换企业，随后才在容器启动阶段失败。
            #[cfg(not(windows))]
            if matches!(command, "init" | "reconfigure") {
                let _lock = self.lock()?;
                self.sync_company_probe()
                    .with_context(|| format!("启动失败（{error:#}），同步企业探测地址也失败"))?;
            }
            return Err(error);
        }
        self.corplink("corp-status", &Value::Null)
    }

    fn corp_platform(&self, op: &str, method: &str, fields: &Value) -> Result<String> {
        #[cfg(windows)]
        {
            let _ = method;
            self.platform_call(
                match op {
                    "init" | "start" => "corp-start",
                    "reconfigure" => "corp-reconfigure",
                    "stop" => "corp-stop",
                    "force-stop" => "corp-force-stop",
                    "authorize" => "corp-authorize",
                    _ => "corp-status",
                },
                &serde_json::to_vec(fields)?,
            )
        }
        #[cfg(not(windows))]
        {
            Self::mac_corp_command(op, method, fields)
        }
    }

    #[cfg(not(windows))]
    pub fn force_stop_corplink() -> Result<String> {
        Self::mac_corp_command("force-stop", "", &Value::Null)
    }

    #[cfg(not(windows))]
    fn mac_corp_command(op: &str, method: &str, fields: &Value) -> Result<String> {
        if op == "authorize" {
            command_input(
                Command::new("/usr/bin/open").arg("http://127.0.0.1:18080/"),
                &[],
            )?;
            return Ok("已打开本人授权页".into());
        }
        let exe = std::env::current_exe()?;
        let bundle = exe
            .parent()
            .and_then(|p| p.parent())
            .context("缺少 App 资源目录")?;
        let script = bundle.join("Resources/corplink/scripts/corplink/stack.sh");
        ensure!(script.is_file(), "此构建缺少飞连运行资源");
        let mut cmd = Command::new("/bin/bash");
        cmd.arg(script).arg(op);
        let mut input = String::new();
        if op == "init" || op == "reconfigure" {
            cmd.arg(method);
            input = format!(
                "{}\n",
                fields["company"].as_str().context("缺少企业识别码")?
            );
            if method == "password" {
                input += &json!({"username":fields["username"],"password":fields["password"]})
                    .to_string();
            }
        }
        command_input(&mut cmd, input.as_bytes())
    }
}

#[derive(Clone, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CorpRules {
    #[serde(default)]
    domain: Vec<String>,
    domain_suffix: Vec<String>,
    ip_cidr: Vec<String>,
    #[serde(default)]
    direct_domain_suffix: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tun_checks: Option<CorpProbe>,
}

#[derive(Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct CorpProbe {
    company_url: String,
}

impl CorpRules {
    const MAX_BYTES: usize = 256 * 1024;

    fn file_text(&self) -> Result<String> {
        let text = serde_json::to_string_pretty(self)?;
        if text.len() <= Self::MAX_BYTES {
            return Ok(text);
        }
        let compact = serde_json::to_string(self)?;
        ensure!(compact.len() <= Self::MAX_BYTES, "内网规则文件超过 256 KiB");
        Ok(compact)
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        ensure!(text.len() <= Self::MAX_BYTES, "内网规则文件超过 256 KiB");
        let rules: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        rules.validate()?;
        Ok(rules)
    }

    fn validate(&self) -> Result<()> {
        if let Some(checks) = &self.tun_checks {
            crate::validate_latency_url(&checks.company_url).context("企业探测地址需要无凭据的 HTTP(S) URL")?;
        }
        for name in self
            .domain
            .iter()
            .chain(&self.domain_suffix)
            .chain(&self.direct_domain_suffix)
        {
            ensure!(
                crate::config::domain(name.trim_start_matches('.')),
                "无效的内网规则域名：{name}"
            );
        }
        for cidr in &self.ip_cidr {
            ensure!(
                cidr.parse::<ipnet::IpNet>().is_ok(),
                "无效的内网规则 CIDR：{cidr}"
            );
        }
        Ok(())
    }

    fn from_personal(personal: &Value) -> Result<Self> {
        match personal.get("internal_rules") {
            Some(value) => Self::from_routes(serde_json::from_value(value.clone())?),
            None => Ok(Self::default()),
        }
    }

    fn from_routes(routes: Vec<crate::config::Rule>) -> Result<Self> {
        let mut list = Self::default();
        for rule in &routes {
            if rule.outbound == "corplink" && rule.network.as_deref() == Some("tcp") {
                list.domain.extend_from_slice(&rule.domain);
                list.domain_suffix.extend_from_slice(&rule.domain_suffix);
                list.ip_cidr.extend_from_slice(&rule.ip_cidr);
            } else if rule.outbound == "direct" {
                list.direct_domain_suffix.extend_from_slice(&rule.domain_suffix);
            }
        }
        // 名称、来源标记和显式 route 不改变匹配；自定义动作或顺序无法等价转换时保留现场。
        let semantic = |mut rule: crate::config::Rule| {
            rule.label.clear();
            rule.corplink_rules_tag = None;
            rule.action = rule.action.filter(|action| action != "route");
            rule
        };
        ensure!(
            routes.into_iter().map(semantic).eq(list.clone().into_routes().into_iter().map(semantic)),
            "内网规则包含无法转换为清单的条件或动作，请先在个人配置编辑器核对 internal_rules"
        );
        Ok(list)
    }

    fn into_routes(mut self) -> Vec<crate::config::Rule> {
        let direct = std::mem::take(&mut self.direct_domain_suffix);
        let mut routes = Vec::new();
        if !self.domain.is_empty() || !self.domain_suffix.is_empty() || !self.ip_cidr.is_empty() {
            routes.extend(self.route_pair());
        }
        if !direct.is_empty() {
            routes.push(crate::config::Rule {
                label: format!("公司直连 · {CORP_FILE}"),
                corplink_rules_tag: Some(CORP_FILE.into()),
                domain_suffix: direct,
                outbound: "direct".into(),
                ..Default::default()
            });
        }
        routes
    }

    fn route_pair(self) -> [crate::config::Rule; 2] {
        use crate::config::Rule;
        let tcp = Rule {
            label: format!("公司内网 · {CORP_FILE}"),
            no_resolve: Some(true),
            corplink_rules_tag: Some(CORP_FILE.into()),
            domain: self.domain,
            domain_suffix: self.domain_suffix,
            ip_cidr: self.ip_cidr,
            network: Some("tcp".into()),
            outbound: "corplink".into(),
            ..Rule::default()
        };
        let udp = Rule {
            network: Some("udp".into()),
            action: Some("reject".into()),
            outbound: String::new(),
            ..tcp.clone()
        };
        [tcp, udp]
    }
}

impl crate::Profile {
    pub(crate) fn copy_corp_rule(&mut self, field: &str, value: String) -> Result<()> {
        let mut rules = CorpRules::default();
        match field {
            "domain" => rules.domain.push(value),
            "domain_suffix" => rules.domain_suffix.push(value),
            "ip_cidr" => rules.ip_cidr.push(value),
            "direct_domain_suffix" => rules.direct_domain_suffix.push(value),
            _ => bail!("未知规则字段"),
        }
        rules.validate()?;
        for mut r in rules.into_routes().into_iter().rev() {
            if r.outbound == "corplink" {
                self.ensure_corp_node()?;
            }
            r.corplink_rules_tag = None;
            r.label = "个人飞连规则".into();
            if !self.routes.personal.contains(&r) {
                self.routes.personal.insert(0, r);
            }
        }
        Ok(())
    }

    fn ensure_corp_node(&mut self) -> Result<()> {
        if let Some(node) = self.nodes.iter().find(|n| n.tag == "corplink") {
            ensure!(node.is_corplink(), "同名节点指向其他端点，请先核对");
        } else {
            self.nodes.push(serde_json::from_value(
                json!({"tag":"corplink","label":"飞连内网","server":"127.0.0.1","port":1080}),
            )?);
        }
        Ok(())
    }

    pub(crate) fn import_corp_rules(&mut self, rules: CorpRules) -> Result<()> {
        self.set_corp_rules(rules)?;
        self.validate()
    }

    fn set_corp_rules(&mut self, mut rules: CorpRules) -> Result<()> {
        self.tun_checks.company_url = rules.tun_checks.take().map(|checks| checks.company_url);
        let routes = rules.into_routes();
        if routes.iter().any(|rule| rule.outbound == "corplink") {
            self.ensure_corp_node()?;
        }
        self.routes.internal = routes;
        Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Profile;

    #[test]
    fn enterprise_probe_distinguishes_tls_from_http_and_connection_errors() -> Result<()> {
        assert_eq!(
            probe_result(true, 0, "302 0.45 0.46", "")?,
            "TCP、TLS 成功，HTTP 302"
        );
        assert_eq!(
            probe_result(false, 0, "200 0 0.1", "")?,
            "TCP 成功，HTTP 200"
        );
        for (exit, timing, trace, phase) in [
            (7, "000 0 0", "", "本机出口"),
            (
                97,
                "",
                "* No authentication method was acceptable.",
                "认证失败",
            ),
            (
                97,
                "",
                "curl: (97) User was rejected by the SOCKS5 server (1 1).",
                "认证失败",
            ),
            (
                97,
                "",
                "* cannot complete SOCKS5 connection to private.example. (5)",
                "目标连接",
            ),
            (97, "", "* invalid version", "代理协商失败"),
            (28, "000 0 0", "", "TCP 连接超时"),
            (28, "000 0 0", "* SOCKS5 request granted", "TLS 握手超时"),
            (60, "000 0 0", "", "证书校验失败"),
            (28, "000 0.1 0.2", "", "HTTP 请求超时"),
            (0, "503 0.1 0.2", "", "HTTP 503"),
        ] {
            let error = probe_result(true, exit, timing, trace).unwrap_err();
            assert!(error.to_string().contains(phase), "{error}");
            assert!(!error.to_string().contains("private.example"));
        }
        Ok(())
    }

    #[test]
    fn corp_phase_distinguishes_a_running_vm_from_a_running_client() -> Result<()> {
        let mut state = json!({"configured":true,"vm":"Running","container":"exited","auth":""});
        assert_eq!(corp_phase(&state)?, "stopped");
        state["container"] = json!("restarting");
        assert_eq!(corp_phase(&state)?, "connecting");
        state["container"] = json!("running");
        for phase in ["connecting", "pending", "ready", "failed"] {
            state["auth"] = json!(phase);
            assert_eq!(corp_phase(&state)?, phase);
        }
        let windows = json!({"vm":"Running","configured":true,"auth":"stopped"});
        assert_eq!(corp_phase(&windows)?, "connecting");
        assert_eq!(
            corp_phase(&json!({"configured":false,"vm":"Stopped","auth":"stopped"}))?,
            "unconfigured"
        );
        Ok(())
    }

    fn import(profile: &Profile, cidr: &str) -> Result<Profile> {
        let mut candidate = profile.clone();
        candidate.import_corp_rules(serde_json::from_value(json!({
            "domain":["vpn.example.test"], "domain_suffix":["corp.example"],
            "ip_cidr":[cidr], "direct_domain_suffix":["example.test"]
        }))?)?;
        Ok(candidate)
    }

    #[test]
    fn compact_corp_file_can_be_saved_and_read_at_the_size_limit() -> Result<()> {
        let rules = CorpRules {
            domain: vec!["a.co".into(); 24_000],
            ..Default::default()
        };
        let input = serde_json::to_string(&rules)?;
        assert!(serde_json::to_string_pretty(&rules)?.len() > CorpRules::MAX_BYTES);
        let stored = CorpRules::parse(&input)?.file_text()?;
        assert!(stored.len() <= CorpRules::MAX_BYTES && CorpRules::parse(&stored)? == rules);
        let too_large = CorpRules {
            domain: vec!["a.co".into(); 40_000],
            ..Default::default()
        };
        assert!(too_large.file_text().is_err());
        Ok(())
    }

    #[test]
    fn tagged_import_only_replaces_managed_rules() -> Result<()> {
        let mut p: Profile =
            serde_json::from_str(include_str!("../../config/sing-box/profile.default.json"))?;
        p.copy_corp_rule("domain_suffix", "personal.example".into())?;
        let manual = p.routes.personal.clone();
        let first = import(&p, "192.0.2.0/24")?;
        let same = import(&first, "192.0.2.0/24")?;
        assert!(first.routes.internal == same.routes.internal);
        let next = import(&same, "198.51.100.0/24")?;
        assert!(next.routes.personal == manual);
        let managed = &next.routes.internal;
        assert_eq!(managed.len(), 3);
        for rule in managed {
            assert_eq!(
                rule.corplink_rules_tag.as_deref(),
                Some(CORP_FILE)
            );
        }
        assert_eq!(managed[0].outbound, "corplink");
        assert_eq!(managed[0].domain, ["vpn.example.test"]);
        assert_eq!(managed[0].ip_cidr, ["198.51.100.0/24"]);
        assert_eq!(managed[1].action.as_deref(), Some("reject"));
        assert_eq!(managed[2].outbound, "direct");
        assert_eq!(managed[2].domain_suffix, ["example.test"]);
        assert!(import(&next, "invalid").is_err());
        Ok(())
    }
}
