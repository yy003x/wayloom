//! 与飞连服务端的 HTTP 交互：接口地址、cookie 持久化、CSRF 与签名头、响应信封。
//!
//! Cookie 由本模块显式管理：发送的 Cookie 头与参与签名的字节完全一致；节点探测的响应
//! 不写入 cookie，只有选定的节点才采用其 cookie。

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use cookie_store::CookieStore;
use reqwest::header::{HeaderValue, CONTENT_TYPE, COOKIE, DATE, SET_COOKIE};
use reqwest::{Method, Url};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

use crate::config::{write_atomic, Config};
use crate::sign;

/// 模拟的官方客户端版本。
const APP_VERSION: &str = "3.3.17";
const BUILD_NUMBER: &str = "8135";
const TIMEOUT: Duration = Duration::from_secs(10);
/// 用户类接口携带的系统标识（与官方移动端一致）。
const USER_QUERY: &str = "os=Android&os_version=2";

/// 服务端要求重新授权：会话失效（code 101）或 HTTP 状态异常。
#[derive(Debug, thiserror::Error)]
#[error("登录态失效，需要重新授权：{reason}")]
pub struct LoggedOut {
    pub reason: String,
    /// HTTP 状态异常时的状态码；code 101 时为空。
    pub status: Option<reqwest::StatusCode>,
}

#[derive(Deserialize)]
pub struct Envelope {
    pub code: i64,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub data: Value,
}

impl Envelope {
    /// 服务端消息和反序列化错误可能回显凭据，只报告操作与状态码。
    pub fn data<T: DeserializeOwned>(self, what: &str) -> Result<T> {
        if self.code != 0 {
            bail!("{what}失败（code={}）", self.code);
        }
        serde_json::from_value(self.data).map_err(|_| anyhow::anyhow!("{what}的响应格式不符合预期"))
    }
}

pub struct Api {
    http: reqwest::Client,
    gateway_http: Option<reqwest::Client>,
    cookies: Mutex<CookieStore>,
    cookie_file: PathBuf,
    server: Url,
    company: String,
    device_id: String,
    /// 服务端时钟减本地时钟（秒），用于 TOTP。
    clock_offset: i64,
    device_query: String,
}

fn os_release(key: &str, default: &str) -> String {
    fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|l| l.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
                .map(|v| v.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| default.to_string())
}

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().user_agent(format!("CorpLink/{APP_VERSION} (linux; Linux; en)")).timeout(TIMEOUT)
}

pub fn http_client() -> Result<reqwest::Client> {
    let mut builder = client_builder();
    let path = std::path::Path::new("/data/control-ca.pem");
    if path.try_exists().context("检查企业 CA 证书")? {
        let pem = fs::read(path).context("读取企业 CA 证书")?;
        builder = builder.add_root_certificate(reqwest::Certificate::from_pem(&pem).context("解析企业 CA 证书")?);
    }
    builder.build().context("初始化 HTTP 客户端")
}

impl Api {
    pub fn new(conf: &Config) -> Result<Api> {
        let server = conf.server.as_deref().context("config.json 缺少 server")?;
        let server = Url::parse(server).with_context(|| format!("无效的 server 地址 {server}"))?;
        let cookie_file = conf.cookie_file();
        let mut cookies = match fs::File::open(&cookie_file) {
            Ok(f) => CookieStore::load_json_all(io::BufReader::new(f)).unwrap_or_else(|_| {
                log::warn!("cookie 文件无法解析，重新授权");
                CookieStore::default()
            }),
            Err(_) => CookieStore::default(),
        };
        for (name, value) in [("device_id", conf.device_id()), ("device_name", conf.device_name.as_deref().unwrap_or_default())] {
            cookies
                .insert_raw(&cookie::Cookie::new(name.to_string(), value.to_string()), &server)
                .context("写入设备 cookie")?;
        }
        let device_query = format!(
            "app_version={APP_VERSION}&brand=&build_number={BUILD_NUMBER}&client_source=FeiLian&language=en&model=&os=Linux&os_release={}&os_version={}&soc={}",
            os_release("ID", "linux"),
            os_release("PRETTY_NAME", "Linux"),
            std::env::consts::ARCH,
        );
        Ok(Api {
            http: http_client()?,
            gateway_http: None,
            cookies: Mutex::new(cookies),
            cookie_file,
            server,
            company: conf.company_name.clone(),
            device_id: conf.device_id().to_string(),
            clock_offset: 0,
            device_query,
        })
    }

    pub fn server(&self) -> &Url {
        &self.server
    }

    pub(crate) fn use_company_gateway(&mut self, company: &Company) -> Result<bool> {
        let portal = Url::parse(&company.domain).context("无效的企业门户地址")?;
        anyhow::ensure!(portal.origin() == self.server.origin(),
            "企业发现结果与当前门户不匹配，无法采用网关证书");
        if !company.enable_self_signed {
            return Ok(false);
        }
        anyhow::ensure!(portal.scheme() == "https", "企业网关证书要求 HTTPS 门户");
        let pem = company.self_signed_cert.as_deref().context("企业启用了自签名证书但未下发网关证书")?;
        let tls = crate::gateway_tls::config(pem)?;
        self.gateway_http = Some(client_builder().use_preconfigured_tls(tls)
            .https_only(true).redirect(reqwest::redirect::Policy::none()).build()?);
        Ok(true)
    }

    fn gateway_client(&self) -> &reqwest::Client {
        self.gateway_http.as_ref().unwrap_or(&self.http)
    }

    /// 服务端时钟下的 Unix 时间。
    pub fn server_time(&self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        (now + self.clock_offset).max(0) as u64
    }

    /// 用户类接口：`<server><path>?os=Android&os_version=2`。
    pub fn user_url(&self, path: &str) -> Result<Url> {
        Ok(self.server.join(&format!("{path}?{USER_QUERY}"))?)
    }

    /// 带设备信息与时间戳的接口（节点列表、建连）。
    pub fn device_url(&self, base: &Url, path: &str) -> Result<Url> {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        Ok(base.join(&format!("{path}?{}&timestamp={ts}", self.device_query))?)
    }

    pub fn endpoint_user_url(base: &Url, path: &str) -> Result<Url> {
        Ok(base.join(&format!("{path}?{USER_QUERY}"))?)
    }

    fn cookie_header(&self, url: &Url) -> Option<Vec<u8>> {
        let store = self.cookies.lock().unwrap();
        let pairs: Vec<String> = store.get_request_values(url).map(|(n, v)| format!("{n}={v}")).collect();
        (!pairs.is_empty()).then(|| pairs.join("; ").into_bytes())
    }

    fn cookie_value(&self, url: &Url, name: &str) -> Option<String> {
        self.cookies.lock().unwrap().get_request_values(url).find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
    }

    /// 保存响应中的 cookie 并持久化。
    pub fn store_cookies<'a>(&self, url: &Url, headers: impl Iterator<Item = &'a HeaderValue>) -> Result<()> {
        let parsed: Vec<cookie::Cookie<'static>> = headers
            .filter_map(|h| std::str::from_utf8(h.as_bytes()).ok())
            .filter_map(|s| cookie::Cookie::parse(s.to_string()).ok())
            .collect();
        if parsed.is_empty() {
            return Ok(());
        }
        self.cookies.lock().unwrap().store_response_cookies(parsed.into_iter(), url);
        self.save_cookies()
    }

    fn save_cookies(&self) -> Result<()> {
        let mut data = Vec::new();
        // 持锁直到替换完成，避免较早的快照在较新的快照之后落盘。
        let store = self.cookies.lock().unwrap();
        store.save_json(&mut data).map_err(|e| anyhow::anyhow!("序列化 cookie: {e}"))?;
        write_atomic(&self.cookie_file, &data).with_context(|| format!("写入 {}", self.cookie_file.display()))
    }

    /// 把服务端域名下的 cookie 复制到选定的节点地址（节点接口按 IP 访问）。
    pub fn adopt_endpoint(&self, endpoint: &Url, set_cookies: &[HeaderValue]) -> Result<()> {
        {
            let mut store = self.cookies.lock().unwrap();
            // 节点已能收到的同名同值 cookie 不再复制，避免以会话 cookie 覆盖持久 cookie。
            let present: Vec<(String, String)> =
                store.get_request_values(endpoint).map(|(n, v)| (n.to_string(), v.to_string())).collect();
            let shared: Vec<(String, String)> = store
                .get_request_values(&self.server)
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .filter(|c| !present.contains(c))
                .collect();
            for (name, value) in shared {
                store.insert_raw(&cookie::Cookie::new(name, value), endpoint).context("复制 cookie 到节点")?;
            }
        }
        self.store_cookies(endpoint, set_cookies.iter())?;
        self.save_cookies()
    }

    /// 发送请求并解析信封。`signature` 为签名字段掩码（见 [`sign`]）。
    pub async fn call(&mut self, method: Method, url: Url, body: Option<Value>, signature: Option<u64>) -> Result<Envelope> {
        self.send(self.http.clone(), method, url, body, signature).await
    }

    pub(crate) async fn call_gateway(&mut self, method: Method, url: Url, body: Option<Value>, signature: Option<u64>) -> Result<Envelope> {
        self.send(self.gateway_client().clone(), method, url, body, signature).await
    }

    async fn send(&mut self, http: reqwest::Client, method: Method, url: Url, body: Option<Value>, signature: Option<u64>) -> Result<Envelope> {
        let body = body.map(|b| b.to_string());
        let cookie = self.cookie_header(&url);
        let csrf = self.cookie_value(&url, "csrf-token");
        let jwt = if signature == Some(sign::CONNECT_VPN) {
            Some(self.cookie_value(&url, "vpn-token").context("缺少 vpn-token cookie，无法签名建连请求")?)
        } else {
            None
        };
        let mut rb = http.request(method.clone(), url.clone());
        if let Some(b) = &body {
            rb = rb.header(CONTENT_TYPE, "application/json").body(b.clone());
        }
        if let Some(c) = &cookie {
            rb = rb.header(COOKIE, HeaderValue::from_bytes(c).context("cookie 含非法字节")?);
        }
        if let Some(t) = &csrf {
            rb = rb.header("csrf-token", t.as_str());
        }
        if let Some(t) = &jwt {
            rb = rb.header("jwt-token", t.as_str());
        }
        if let Some(mask) = signature {
            let r = sign::Request {
                method: method.as_str(),
                path: url.path(),
                query: url.query().unwrap_or(""),
                body: body.as_deref().unwrap_or(""),
                cookie: cookie.as_deref().unwrap_or_default(),
                csrf: csrf.as_deref().unwrap_or(""),
                jwt: jwt.as_deref().unwrap_or(""),
            };
            rb = rb.header("sign", sign::header(mask, &self.company, &self.device_id, &r));
        }
        let what = url.path().to_string();
        let resp = rb.send().await.map_err(reqwest::Error::without_url).with_context(|| format!("请求 {what} 失败"))?;
        if let Some(date) = resp.headers().get(DATE).and_then(|d| d.to_str().ok()).and_then(|d| httpdate::parse_http_date(d).ok()) {
            let server = date.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
            let local = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
            self.clock_offset = server - local;
        }
        self.store_cookies(&url, resp.headers().get_all(SET_COOKIE).iter())?;
        let status = resp.status();
        if !status.is_success() {
            return Err(LoggedOut { reason: format!("{what} 返回 HTTP {status}"), status: Some(status) }.into());
        }
        let text = resp.text().await.with_context(|| format!("读取 {what} 的响应"))?;
        // 响应可能含令牌，出错时只报告长度。
        let envelope: Envelope = decode_envelope(&text, &what)?;
        if envelope.code == 101 {
            return Err(LoggedOut { reason: format!("{what} 返回 code=101"), status: None }.into());
        }
        Ok(envelope)
    }

    /// 探测节点：返回延迟与响应中的 cookie（不写入 cookie 存储）。
    pub async fn probe(&self, endpoint: &Url) -> Result<(Duration, Vec<HeaderValue>)> {
        let url = Self::endpoint_user_url(endpoint, "/vpn/ping")?;
        let mut rb = self.gateway_client().get(url);
        if let Some(c) = self.cookie_header(&self.server) {
            rb = rb.header(COOKIE, HeaderValue::from_bytes(&c)?);
        }
        let started = Instant::now();
        let resp = rb.send().await.map_err(reqwest::Error::without_url).context("节点探测失败")?;
        let status = resp.status();
        let set_cookies = resp.headers().get_all(SET_COOKIE).iter().cloned().collect();
        let text = resp.text().await.context("读取节点探测响应")?;
        let latency = started.elapsed();
        if !status.is_success() {
            bail!("节点探测返回 HTTP {status}");
        }
        let envelope: Envelope = decode_envelope(&text, "节点探测")?;
        if envelope.code != 0 {
            bail!("节点探测失败（code={}）", envelope.code);
        }
        Ok((latency, set_cookies))
    }
}

fn decode_envelope(text: &str, what: &str) -> Result<Envelope> {
    serde_json::from_str(text).map_err(|_| anyhow::anyhow!("{what} 的响应格式无效（{} 字节）", text.len()))
}

/// 企业代号查询接口；服务端地址未配置时，这是启动后的第一个请求。
pub const MATCH_URL: &str = "https://corplink.volcengine.cn/api/match";

#[derive(Deserialize)]
pub struct Company {
    pub domain: String,
    #[serde(default)]
    enable_self_signed: bool,
    self_signed_cert: Option<String>,
}

impl Company {
    pub fn save_initial_portal(&self, conf: &mut Config) -> Result<()> {
        conf.server = Some(self.domain.clone());
        // 门户和发现服务声明的信任策略必须在同一次原子替换中落盘。
        if self.enable_self_signed && conf.directory_gateway_tls.is_none() {
            conf.directory_gateway_tls = Some(true);
        }
        conf.save()
    }
}

/// 只向已验证的官方发现服务提交企业码，节点无权声明自己的信任证书。
pub async fn lookup_company(company: &str) -> Result<Company> {
    let resp = client_builder().https_only(true).redirect(reqwest::redirect::Policy::none()).build()?
        .post(MATCH_URL)
        .header(CONTENT_TYPE, "application/json")
        .body(serde_json::json!({ "code": company }).to_string())
        .send()
        .await
        .context("查询企业服务端地址")?;
    anyhow::ensure!(resp.status().is_success(), "查询企业服务端失败：HTTP {}", resp.status());
    let text = resp.text().await.context("读取企业查询响应")?;
    let envelope: Envelope = decode_envelope(&text, "企业查询")?;
    envelope.data("查询企业服务端地址")
}

pub async fn lookup_server(company: &str) -> Result<String> {
    Ok(lookup_company(company).await?.domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_errors_never_echo_credentials() {
        let secret = "credential-that-must-not-be-logged";
        let malformed = serde_json::json!({"code": secret}).to_string();
        let error = decode_envelope(&malformed, "测试").err().unwrap();
        assert!(!format!("{error:#}").contains(secret));
        for code in [0, 101, 500] {
            let envelope = Envelope { code, message: Some(secret.into()), data: Value::String(secret.into()) };
            let error = envelope.data::<u64>("测试").unwrap_err();
            assert!(!format!("{error:#}").contains(secret));
        }
    }
}
