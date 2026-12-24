use crate::{
    Controller,
    imports::{Template, template_draft},
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, serde::Serialize, Deserialize)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub(crate) fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn from_error(e: &anyhow::Error) -> Self {
        let code = e
            .downcast_ref::<Self>()
            .map_or("operation_failed", |e| e.code.as_str());
        Self::new(code, &format!("{e:#}"))
    }
    pub(crate) fn from_stderr(bytes: &[u8]) -> anyhow::Error {
        match serde_json::from_slice::<Self>(bytes) {
            Ok(e) => e.into(),
            Err(_) => anyhow::anyhow!("{}", String::from_utf8_lossy(bytes).trim()),
        }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}

#[derive(Deserialize)]
pub(crate) struct Credential {
    pub(crate) tag: String,
    pub(crate) account: String,
    pub(crate) password: Option<String>,
}

impl Controller {
    pub fn desktop_action(&self, action: &str, request: Value) -> Result<Value> {
        match action {
            "profile" => self.desktop_profile(),
            "system-rules-read" => self.system_document(),
            "verify-rule-pack" => {
                let pack = crate::rule_data::Pack::verify(request["bundle"].as_str().context("缺少规则包")?)?;
                if let Some(version) = request["version"].as_str() {
                    anyhow::ensure!(pack.selection.version == version, "签名版本与发布版本不一致");
                }
                if let Some(raw) = request["corporate"].as_str() {
                    pack.verify_corp(raw)?;
                }
                Ok(json!({"version":pack.selection.version,"count":pack.rules.len()}))
            }
            "corp-rules-read" => self.read_corp_rules(),
            "corp-rules-path" => Ok(json!(self.corp_path())),
            "corp-rules-validate" => Ok(json!(crate::corplink::CorpRules::parse(
                request.as_str().context("缺少内网规则 JSON")?
            )?)),
            "corp-rules-save" => Ok(json!(self.submit_corp_rules(&request)?)),
            "status" => self.status(),
            "prepare-refresh" => Ok(serde_json::to_value(
                self.prepare_refresh(request.as_str().context("缺少订阅来源")?)?,
            )?),
            "share-profile" => Ok(json!(serde_json::to_string_pretty(
                &self.shareable_profile()?
            )?)),
            "raw-profile" => Ok(json!(self.profile_text()?)),
            "editor-profile" => {
                let base = self.personal_text()?;
                // 磁盘上的配置原文用于并发校验；无法解析的草稿仍可在 JSON 编辑器中修正。
                let draft = self.personal_editor_text(&base)?;
                Ok(json!({"base":base,"text":draft}))
            }
            "edit" => Ok(json!(self.panel_update(&request.to_string())?)),
            "set-tun" | "set-system-proxy" => {
                let enabled = request.as_bool().context("缺少入口开关状态")?;
                let tun = action == "set-tun";
                #[cfg(not(windows))]
                let message = if tun && enabled {
                    self.action("panel-tun-on", None)?
                } else {
                    use crate::NetworkSwitch;
                    self.set_network(
                        if tun {
                            NetworkSwitch::Tun
                        } else {
                            NetworkSwitch::SystemProxy
                        },
                        Some(enabled),
                    )?
                };
                #[cfg(windows)]
                let message = {
                    let key = if tun { "tun" } else { "system_proxy" };
                    self.panel_update(&json!({"changes":{(key):enabled}}).to_string())?
                };
                Ok(json!(message))
            }
            "credential" => {
                let c: Credential = serde_json::from_value(request)?;
                self.update_password(&c.tag, &c.account, c.password.as_deref())?;
                Ok(json!("凭据已保存，在应用配置或下次启动时生效"))
            }
            "template" => {
                let mut p: crate::Profile =
                    serde_json::from_str(request["text"].as_str().context("缺少编辑草稿")?)?;
                let t: Template = serde_json::from_value(request["template"].clone())?;
                if t == Template::Services {
                    p.service_rules = Some(self.stored_files()?.retained_rules()?);
                }
                template_draft(&mut p, t)?;
                p.service_rules = None;
                Ok(json!(serde_json::to_string_pretty(&p)?))
            }
            "start" | "stop" | "restart" => {
                #[cfg(not(windows))]
                let message = self.action(
                    match action {
                        "start" => "panel-start",
                        "restart" => "panel-restart",
                        _ => "stop",
                    },
                    None,
                )?;
                #[cfg(windows)]
                let message = self.platform_call(action, &[])?;
                Ok(json!(message))
            }
            #[cfg(not(windows))]
            "force-stop" => Ok(json!(self.action("force-stop", None)?)),
            #[cfg(windows)]
            "force-stop" => Ok(json!(self.platform_call("stop", &[])?)),
            "connections" => self.connections(),
            "lookup-rule" => self.lookup_rule(&request),
            "lookup-runtime" => self.lookup_runtime(&request),
            "service-chains" => self.service_chains(),
            "logs" => Ok(json!(self.logs()?)),
            "speed" => self.group_test(serde_json::from_value(request)?, |_, _| Ok(())),
            "preferences" | "refresh-due" => self.desktop_preferences(action, &request),
            "interfaces" => Ok(json!(self.physical_interfaces()?)),
            "health" => self.desktop_health(),
            "outlets" | "exit-ip" | "service-latency" => {
                self.desktop_outlet_probe(action, &request)
            }
            "corp-status" | "corp-start" | "corp-stop" | "corp-force-stop" | "corp-reconfigure"
            | "corp-authorize" | "corp-probe" => self.corplink(action, &request),
            #[cfg(not(windows))]
            "helper-status" => Ok(json!(crate::manager::bundled_status()?)),
            #[cfg(not(windows))]
            "helper-install" => Ok(json!(self.action("panel-install-helper", None)?)),
            #[cfg(not(windows))]
            "helper-remove" => {
                crate::manager::uninstall()?;
                Ok(json!("后台服务已卸载"))
            }
            _ => bail!("未知桌面操作 {action}"),
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn operation_phase(phase: &str) -> Result<()> {
    if let Some(dir) = std::env::var_os("WAYLOOM_OPERATION_DIR") {
        std::fs::write(std::path::Path::new(&dir).join("phase"), phase)?;
    }
    Ok(())
}

pub(crate) fn curl() -> Result<std::path::PathBuf> {
    #[cfg(windows)]
    {
        Ok(
            std::path::PathBuf::from(std::env::var_os("SystemRoot").context("缺少 SystemRoot")?)
                .join("System32/curl.exe"),
        )
    }
    #[cfg(not(windows))]
    {
        Ok("/usr/bin/curl".into())
    }
}
pub(crate) fn command_output(command: &mut std::process::Command, input: &[u8]) -> Result<std::process::Output> {
    use std::io::Write;
    let mut file = crate::layout::tempfile()?;
    file.write_all(input)?;
    std::io::Seek::rewind(&mut file)?;
    Ok(command.stdin(file).output()?)
}

#[cfg(not(windows))]
pub(crate) fn command_input(command: &mut std::process::Command, input: &[u8]) -> Result<String> {
    let result = command_output(command, input)?;
    anyhow::ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(String::from_utf8(result.stdout)?.trim_end().to_string())
}
