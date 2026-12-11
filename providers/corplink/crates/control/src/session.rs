//! 一次 VPN 会话：TPS 授权或账号密码登录（必要时）→ 按延迟选择节点 → 获取 WireGuard 配置；退出时上报断开。

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{lookup_company, Api, Company, LoggedOut};
use crate::auth_web::AuthWeb;
use crate::config::{decode_key, Config, RouteMode, State};
use crate::login::{Credentials, Login, NeedsAttention};
use crate::sign;
use crate::totp;
use crate::vpn::{self, Node, PeerInfo, Vpn};

/// 每轮授权等待时长，与授权链接有效期一致。
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(180);
const AUTH_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// 授权尚未完成时服务端返回的状态码。
const AUTH_PENDING_CODE: i64 = 3040;

pub struct Session {
    conf: Config,
    api: Api,
    auth: AuthWeb,
    login: Login,
    checked_directory: bool,
    /// 当前连接的节点接口地址。
    endpoint: Option<Url>,
}

#[derive(Deserialize)]
struct LoginSetting {
    #[serde(default)]
    login_orders: Vec<String>,
    #[serde(default)]
    login_version: String,
    #[serde(default)]
    password_encrypted: bool,
}

#[derive(Deserialize)]
struct TpsLink {
    alias: String,
    login_url: String,
    token: String,
}

#[derive(Deserialize)]
struct UrlData {
    #[serde(default)]
    url: String,
}

/// otpauth URI 中的 TOTP 密钥。
fn otp_secret(uri: &str) -> Option<String> {
    let url = Url::parse(uri).ok()?;
    url.query_pairs().find(|(k, _)| k == "secret").map(|(_, v)| v.into_owned())
}

/// 服务端明确拒绝了会话或登录：code 101 或 HTTP 4xx（429 除外）。5xx、429 与网络错误视为暂时故障。
fn rejected(e: &anyhow::Error) -> Option<&LoggedOut> {
    e.downcast_ref::<LoggedOut>().filter(|l| l.status.is_none_or(|s| !s.is_server_error() && s.as_u16() != 429))
}

fn expired(e: &anyhow::Error) -> bool {
    e.downcast_ref::<LoggedOut>().is_some_and(|l| {
        l.status.is_none_or(|s| matches!(s.as_u16(), 401 | 403))
    })
}

/// 服务端返回的状态值只在是简单标识符时写入日志。
fn ident(s: &str) -> &str {
    if !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        s
    } else {
        "-"
    }
}

/// v1 账号密码登录；成功后 cookie 即登录态。服务端的 message 可能回显账号，不写日志。
async fn password_login(api: &mut Api, setting: &LoginSetting, c: &Credentials) -> Result<()> {
    let attention = |m: String| -> anyhow::Error { NeedsAttention(m).into() };
    if setting.login_version != "v1" {
        return Err(attention(format!("服务端登录版本为 {}，账号密码登录只支持 v1", ident(&setting.login_version))));
    }
    if !setting.login_orders.iter().any(|o| o == "feilian") {
        return Err(attention(format!("服务端未启用账号密码登录（可用：{}）", setting.login_orders.join(", "))));
    }
    if !setting.password_encrypted {
        return Err(attention("服务端未声明 password_encrypted，与 v1 密码格式不符".into()));
    }
    let mut url = api.user_url("/api/v1/login")?;
    url.query_pairs_mut().append_pair("client_source", "FeiLian");
    let body = json!({
        "login_scene": "feilian",
        "account_type": c.account_type,
        "account": c.account,
        "password": c.encrypted_password()?,
    });
    log::info!("使用账号密码登录（{}）", c.account_type);
    let envelope = match api.call(Method::POST, url, Some(body), None).await {
        Ok(envelope) => envelope,
        Err(e) => match rejected(&e) {
            Some(l) => return Err(attention(format!("账号密码登录被拒绝（{}）", l.reason))),
            None => return Err(e),
        },
    };
    if envelope.code != 0 {
        return Err(attention(format!(
            "账号密码登录被拒绝（code={}）：核对 FEILIAN_USERNAME、FEILIAN_PASSWORD，或账号是否被锁定",
            envelope.code
        )));
    }
    let result = envelope.data.get("result").and_then(Value::as_str).unwrap_or("success");
    if result != "success" {
        let action = envelope.data.pointer("/next/action").and_then(Value::as_str).unwrap_or_default();
        return Err(attention(format!(
            "账号密码登录需要额外验证（result={}，next.action={}），无法无人值守完成",
            ident(result),
            ident(action)
        )));
    }
    log::info!("账号密码登录成功");
    Ok(())
}

/// 节点接口地址：与服务端相同的协议，主机为节点地址。
fn endpoint_url(server: &Url, node: &Node) -> Result<Url> {
    let host = if node.ip.contains(':') { format!("[{}]", node.ip) } else { node.ip.clone() };
    Url::parse(&format!("{}://{host}:{}/", server.scheme(), node.api_port)).with_context(|| format!("无效的节点地址 {}", node.ip))
}

/// 选择延迟最低的节点；延迟相同时取列表中靠前的。探测失败的节点被跳过。
pub fn fastest<T>(results: Vec<(usize, Result<(Duration, T)>)>) -> Option<(usize, T)> {
    results
        .into_iter()
        .filter_map(|(i, r)| r.ok().map(|(latency, extra)| (latency, i, extra)))
        .min_by_key(|(latency, i, _)| (*latency, *i))
        .map(|(_, i, extra)| (i, extra))
}

impl Session {
    pub fn new(conf: Config, auth: AuthWeb, login: Login) -> Result<Session> {
        let api = Api::new(&conf)?;
        Ok(Session { conf, api, auth, login, checked_directory: false, endpoint: None })
    }

    pub fn use_directory(&mut self, company: &Company) -> Result<bool> {
        self.checked_directory = true;
        if self.conf.directory_gateway_tls == Some(false) {
            return Ok(false);
        }
        let enabled = self.api.use_company_gateway(company)?;
        anyhow::ensure!(enabled || self.conf.directory_gateway_tls != Some(true), "当前企业配置要求发现服务下发网关证书");
        Ok(enabled)
    }

    /// 获取隧道配置；登录态失效时重新授权一次。
    pub async fn connect(&mut self) -> Result<Vpn> {
        let mut retried = false;
        loop {
            let mut fresh = false;
            if self.conf.state != Some(State::Login) {
                self.authorize().await?;
                fresh = true;
            }
            match self.try_connect().await {
                Err(e) if fresh && matches!(self.login, Login::Password(_)) => return Err(self.unusable_session(e)),
                Err(e) if !retried && expired(&e) => {
                    log::warn!("{e:#}");
                    self.set_state(State::Init)?;
                    retried = true;
                }
                result => return result,
            }
        }
    }

    /// 只读检查现有会话。仅明确的会话失效（code 101、HTTP 401/403）才使登录态失效；
    /// 网络错误、5xx 或其他响应异常不触发重新登录。
    pub async fn check_session(&mut self) -> Result<bool> {
        let url = self.api.device_url(self.api.server(), "/api/vpn/list")?;
        match self.api.call(Method::GET, url, None, Some(sign::LIST_VPN)).await {
            Err(e) if expired(&e) => {
                self.set_state(State::Init)?;
                Ok(false)
            }
            result => {
                result?.data::<Value>("检查会话")?;
                Ok(true)
            }
        }
    }

    fn set_state(&mut self, state: State) -> Result<()> {
        self.conf.state = Some(state);
        self.conf.save()
    }

    /// 刚用账号密码登录就被拒绝的会话说明登录结果不足以建连；重新登录只会重复失败，交给人工排查。
    fn unusable_session(&self, e: anyhow::Error) -> anyhow::Error {
        match (&self.login, rejected(&e)) {
            (Login::Password(_), Some(l)) => NeedsAttention(format!("账号密码登录成功，但会话不可用（{}）", l.reason)).into(),
            _ => e,
        }
    }

    /// 登录：按登录方式完成认证，保存服务端下发的 2FA 密钥。
    async fn authorize(&mut self) -> Result<()> {
        let setting: LoginSetting = self
            .api
            .call(Method::GET, self.api.user_url("/api/login/setting")?, None, None)
            .await?
            .data("读取登录方式")?;
        let mut uri = match &self.login {
            Login::Password(c) => {
                password_login(&mut self.api, &setting, c).await?;
                String::new()
            }
            Login::Tps => self.authorize_tps(&setting).await?,
        };
        if uri.is_empty() {
            match self.otp_uri().await {
                Ok(u) => uri = u,
                // 与 corplink-rs 一致：账号密码登录后读取失败不致命，会话是否可用由随后的节点列表判断。
                Err(e) if matches!(self.login, Login::Password(_)) => log::warn!("读取 2FA 密钥失败，继续建连：{e:#}"),
                Err(e) => return Err(e),
            }
        }
        self.conf.code = otp_secret(&uri);
        match &self.conf.code {
            Some(_) => log::info!("登录成功，已保存 2FA 密钥"),
            None => log::info!("登录成功，服务端未下发 2FA 密钥"),
        }
        self.set_state(State::Login)
    }

    async fn otp_uri(&mut self) -> Result<String> {
        let url = self.api.user_url("/api/v2/p/otp")?;
        Ok(self.api.call(Method::POST, url, Some(json!({})), None).await?.data::<UrlData>("读取 2FA 密钥")?.url)
    }

    /// TPS 授权：把授权链接交给本地授权页，轮询直到用户确认或超时。返回确认结果中的 otpauth URI（可能为空）。
    async fn authorize_tps(&mut self, setting: &LoginSetting) -> Result<String> {
        let platform = self.conf.platform().to_string();
        if !setting.login_orders.contains(&platform) {
            bail!("服务端未启用登录方式 {platform}（可用：{}）", setting.login_orders.join(", "));
        }
        loop {
            let links: Vec<TpsLink> = self.api
                .call(Method::GET, self.api.user_url("/api/tpslogin/link")?, None, None)
                .await?
                .data("读取授权链接")?;
            let link = links.into_iter().find(|l| l.alias == platform).with_context(|| format!("服务端没有 {platform} 授权链接"))?;
            // 等待本人确认时只更新过期票据，避免无人值守时为刷新链接而重启容器。
            self.auth.pending(&link.login_url, AUTH_TIMEOUT);
            log::info!("等待 {platform} 授权，请执行 make corplink auth 打开本地授权页");
            if let Some(uri) = self.poll_authorization(&link.token).await? {
                self.auth.connecting();
                return Ok(uri);
            }
        }
    }

    async fn poll_authorization(&mut self, token: &str) -> Result<Option<String>> {
        let deadline = Instant::now() + AUTH_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Ok(None);
            }
            let envelope = self
                .api
                .call(Method::POST, self.api.user_url("/api/tpslogin/token/check")?, Some(json!({ "token": token })), None)
                .await?;
            let pending = envelope.code == AUTH_PENDING_CODE || envelope.message.as_deref() == Some("用户未登录");
            if !pending {
                return Ok(Some(envelope.data::<UrlData>("确认授权")?.url));
            }
            tokio::time::sleep(AUTH_POLL_INTERVAL).await;
        }
    }

    async fn try_connect(&mut self) -> Result<Vpn> {
        let latency = match self.conf.vpn_select_strategy.as_deref() {
            Some("latency") => true,
            None | Some("default") => false,
            Some(_) => bail!("不支持的 vpn_select_strategy，只能为 default 或 latency"),
        };
        let server = self.api.server().clone();
        let mut nodes: Vec<Node> = self
            .api
            .call(Method::GET, self.api.device_url(&server, "/api/vpn/list")?, None, Some(sign::LIST_VPN))
            .await?
            .data("读取节点列表")?;
        let wanted = self.conf.vpn_server_name.clone().filter(|n| !n.is_empty());
        nodes.retain(|n| matches!(n.protocol_mode, 1 | 2) && wanted.as_ref().is_none_or(|w| *w == n.en_name));
        if nodes.is_empty() {
            bail!("没有可用节点（要求名称 {}）", wanted.as_deref().unwrap_or("任意"));
        }
        let (mut selected, certificate_failed) = self.select_node(&nodes, latency).await;
        // 旧配置只在证书验证失败时试用发现服务的证书，探测实际成功后再迁移。
        if selected.is_none() && certificate_failed && server.scheme() == "https"
            && !self.checked_directory && self.conf.directory_gateway_tls.is_none() {
            let company = lookup_company(&self.conf.company_name).await.context("节点连接失败，查询企业网关证书")?;
            if self.use_directory(&company)? {
                selected = self.select_node(&nodes, latency).await.0;
                if selected.is_some() {
                    self.conf.directory_gateway_tls = Some(true);
                    self.conf.save()?;
                }
            }
        }
        let (index, set_cookies) = selected.context("所有节点探测失败")?;
        let node = nodes.swap_remove(index);
        let endpoint = endpoint_url(&server, &node)?;
        self.api.adopt_endpoint(&endpoint, &set_cookies)?;
        self.endpoint = Some(endpoint.clone());

        let otp = match self.conf.code.as_deref().filter(|c| !c.is_empty()) {
            Some(secret) => totp::code(secret, self.api.server_time())?,
            // 登录已完成验证，服务端未下发密钥时动态码为空。
            None => String::new(),
        };
        let body = json!({ "public_key": self.conf.public_key(), "otp": otp });
        let peer: PeerInfo = self
            .api
            .call_gateway(Method::POST, self.api.device_url(&endpoint, "/vpn/conn")?, Some(body), Some(sign::CONNECT_VPN))
            .await?
            .data("建连")?;
        let peer_key = decode_key(&peer.public_key)?;
        let endpoint = tokio::net::lookup_host((node.ip.as_str(), node.vpn_port))
            .await
            .with_context(|| format!("解析节点地址 {}", node.ip))?
            .min_by_key(|a| a.is_ipv6())
            .context("节点地址没有可用 IP")?;
        let protocol = vpn::protocol(&node, self.conf.force_protocol.as_deref());
        log::info!("连接节点 {}：{endpoint}，外层 {protocol:?}", node.en_name);
        let mut vpn = vpn::build(peer, peer_key, endpoint, self.conf.route_mode.unwrap_or_default(), protocol)?;
        vpn::apply_policy(&mut vpn, &self.conf).await?;
        Ok(vpn)
    }

    async fn select_node(&self, nodes: &[Node], latency: bool) -> (Option<(usize, Vec<reqwest::header::HeaderValue>)>, bool) {
        let probes = nodes.iter().enumerate().map(|(i, node)| async move {
            let result = async { self.api.probe(&endpoint_url(self.api.server(), node)?).await }.await;
            match &result {
                Ok((elapsed, _)) => log::info!("节点 {} 延迟 {}ms", node.en_name, elapsed.as_millis()),
                Err(e) => log::warn!("节点 {} 探测失败: {e:#}", node.en_name),
            }
            (i, result)
        });
        let results = futures::future::join_all(probes).await;
        let certificate_failed = results.iter().filter_map(|(_, r)| r.as_ref().err())
            .any(crate::gateway_tls::certificate_failure);
        let selected = if latency {
            fastest(results)
        } else {
            results.into_iter().find_map(|(i, r)| r.ok().map(|(_, cookies)| (i, cookies)))
        };
        (selected, certificate_failed)
    }

    /// 向服务端上报断开。
    pub async fn disconnect(&mut self, vpn: &Vpn) -> Result<()> {
        let endpoint = self.endpoint.clone().context("尚未连接")?;
        let mode = match self.conf.route_mode.unwrap_or_default() {
            RouteMode::Full => "Full",
            RouteMode::Split => "Split",
        };
        let body = json!({
            "ip": format!("{}/{}", vpn.v4, vpn.prefix),
            "public_key": self.conf.public_key(),
            "mode": mode,
            "type": "101",
        });
        self.api
            .call_gateway(Method::POST, Api::endpoint_user_url(&endpoint, "/vpn/report")?, Some(body), None)
            .await?
            .data::<serde_json::Value>("上报断开")
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 在隔离容器中传入已登录会话的临时副本，仅走发现、节点列表和探测，不创建隧道。
    #[tokio::test]
    #[ignore = "需要真实企业的测试会话"]
    async fn probe_directory_gateway_after_login() -> Result<()> {
        let conf = Config::load(std::env::var("WAYLOOM_TEST_SESSION_COPY")?)?;
        let mut api = Api::new(&conf)?;
        let company = lookup_company(&conf.company_name).await?;
        anyhow::ensure!(api.use_company_gateway(&company)?, "此企业未启用发现接口下发的网关证书");
        let list = api.device_url(api.server(), "/api/vpn/list")?;
        let nodes: Vec<Node> = api.call(Method::GET, list, None, Some(sign::LIST_VPN)).await?.data("读取节点列表")?;
        let mut failure = None;
        for node in nodes.into_iter().filter(|n| matches!(n.protocol_mode, 1 | 2)) {
            let endpoint = endpoint_url(api.server(), &node)?;
            match api.probe(&endpoint).await {
                Ok(_) => return Ok(()),
                Err(e) => failure = Some(e),
            }
        }
        Err(failure.unwrap_or_else(|| anyhow::anyhow!("没有可探测的节点")))
    }

    #[test]
    fn extracts_totp_secret() {
        assert_eq!(otp_secret("otpauth://totp/gil:me?secret=JBSWY3DPEHPK3PXP&issuer=x").as_deref(), Some("JBSWY3DPEHPK3PXP"));
        assert_eq!(otp_secret(""), None);
        assert_eq!(otp_secret("otpauth://totp/x?issuer=y"), None);
    }

    #[test]
    fn picks_lowest_latency_then_list_order() {
        let ms = Duration::from_millis;
        let results = vec![
            (0, Err(anyhow::anyhow!("down"))),
            (1, Ok((ms(30), "b"))),
            (2, Ok((ms(10), "c"))),
            (3, Ok((ms(10), "d"))),
        ];
        assert_eq!(fastest(results), Some((2, "c")));
        assert_eq!(fastest::<()>(vec![(0, Err(anyhow::anyhow!("down")))]), None);
    }

    #[test]
    fn endpoint_uses_server_scheme_and_node_address() {
        let server = Url::parse("https://vpn.example.com").unwrap();
        let node = |ip: &str| Node { ip: ip.into(), api_port: 8443, vpn_port: 7245, protocol_mode: 2, en_name: String::new() };
        assert_eq!(endpoint_url(&server, &node("203.0.113.7")).unwrap().as_str(), "https://203.0.113.7:8443/");
        assert_eq!(endpoint_url(&server, &node("2001:db8::1")).unwrap().as_str(), "https://[2001:db8::1]:8443/");
        assert_eq!(endpoint_url(&server, &node("vpn.example.com")).unwrap().as_str(), "https://vpn.example.com:8443/");
    }
}
