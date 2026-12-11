use crate::config::Node;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Socks5,
    Http,
    Shadowsocks,
    Trojan,
    Vless,
}

impl Protocol {
    pub fn is_socks(&self) -> bool {
        *self == Self::Socks5
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    pub method: String,
    pub tls: bool,
    pub server_name: String,
    pub alpn: Vec<String>,
    pub fingerprint: String,
    pub reality_key: String,
    pub short_id: String,
    pub flow: String,
    pub transport: String,
    pub path: String,
    pub host: String,
    pub grpc_service: String,
    pub udp: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tcp_fast_open: bool,
}

impl Node {
    pub(crate) fn endpoint_key(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        // 标签、端点、账号和 TLS 身份共同决定可使用的本机凭据。
        let identity = serde_json::to_vec(&(
            &self.tag,
            self.protocol,
            self.server.to_ascii_lowercase(),
            self.port,
            &self.username,
            self.options.clone().unwrap_or_default(),
        ))?;
        Ok(format!("{:x}", Sha256::digest(identity)))
    }

    pub(crate) fn requires_secret(&self) -> bool {
        !matches!(self.protocol, Protocol::Socks5 | Protocol::Http) || !self.username.is_empty()
    }

    pub(crate) fn validate_protocol(&self) -> Result<()> {
        ensure!(
            self.password.is_none() || self.requires_secret(),
            "带密码的代理需要用户名"
        );
        if let Some(o) = &self.options {
            ensure!(
                matches!(o.transport.as_str(), "" | "tcp" | "ws" | "grpc"),
                "不支持的传输"
            );
            ensure!(
                o.transport.is_empty()
                    || o.transport == "tcp"
                    || matches!(self.protocol, Protocol::Trojan | Protocol::Vless),
                "该协议不支持此传输"
            );
            ensure!(
                o.reality_key.is_empty() || (self.protocol == Protocol::Vless && o.tls),
                "Reality 需要 VLESS TLS"
            );
            ensure!(
                !o.tls
                    || matches!(
                        self.protocol,
                        Protocol::Http | Protocol::Trojan | Protocol::Vless
                    ),
                "SOCKS5 和 Shadowsocks 不支持此 TLS 配置"
            );
        }
        Ok(())
    }

    pub(crate) fn outbound(&self, saved: Option<&String>) -> Result<Value> {
        let o = self.options.clone().unwrap_or_default();
        let mut result = json!({"type":self.protocol,"tag":self.tag,"server":self.server,"server_port":self.port});
        let key = || {
            self.password
                .as_ref()
                .or(saved)
                .filter(|v| !v.is_empty())
                .with_context(|| format!("请在个人配置中填写节点 {} 的密码或 UUID", self.tag))
        };
        match self.protocol {
            Protocol::Socks5 | Protocol::Http => {
                if self.protocol.is_socks() {
                    result["type"] = json!("socks");
                    result["version"] = json!("5");
                }
                if !self.username.is_empty() {
                    result["username"] = json!(self.username);
                    result["password"] = json!(key()?);
                }
            }
            Protocol::Shadowsocks => {
                ensure!(!o.method.is_empty(), "Shadowsocks 节点缺少加密方式");
                result["method"] = json!(o.method);
                result["password"] = json!(key()?);
            }
            Protocol::Trojan => {
                result["password"] = json!(key()?);
            }
            Protocol::Vless => {
                result["uuid"] = json!(key()?);
                if !o.flow.is_empty() {
                    result["flow"] = json!(o.flow);
                }
            }
        }
        if o.tls || self.protocol == Protocol::Trojan {
            let mut tls = json!({"enabled":true});
            if !o.server_name.is_empty() {
                tls["server_name"] = json!(o.server_name);
            }
            if !o.alpn.is_empty() {
                tls["alpn"] = json!(o.alpn);
            }
            if !o.fingerprint.is_empty() {
                tls["utls"] = json!({"enabled":true,"fingerprint":o.fingerprint});
            }
            if !o.reality_key.is_empty() {
                tls["reality"] =
                    json!({"enabled":true,"public_key":o.reality_key,"short_id":o.short_id});
            }
            result["tls"] = tls;
        }
        match o.transport.as_str() {
            "ws" => {
                let mut tr = json!({"type":"ws","path":o.path});
                if !o.host.is_empty() {
                    tr["headers"] = json!({"Host":o.host});
                }
                result["transport"] = tr;
            }
            "grpc" => result["transport"] = json!({"type":"grpc","service_name":o.grpc_service}),
            _ => {}
        }
        if o.udp == Some(false) && self.protocol != Protocol::Http {
            result["network"] = json!("tcp");
        }
        if o.tcp_fast_open {
            result["tcp_fast_open"] = json!(true);
        }
        Ok(result)
    }
}
