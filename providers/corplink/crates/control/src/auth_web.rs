use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Default)]
enum Status {
    #[default]
    Connecting,
    Pending { url: String, expires: Instant },
    Ready,
    /// 登录需要人工处理，客户端已停止自动重试。
    Failed,
}

/// 生成 /metrics 文本的回调（运行指标，不含任何凭据）。
pub type Metrics = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct AuthWeb {
    status: Arc<Mutex<Status>>,
    metrics: Arc<Mutex<Option<Metrics>>>,
    address: SocketAddr,
}

impl AuthWeb {
    pub async fn start(address: &str) -> Result<Self> {
        let listener = TcpListener::bind(address)
            .await
            .context("监听本机授权页失败")?;
        Self::from_listener(listener)
    }

    pub fn from_listener(listener: TcpListener) -> Result<Self> {
        let web = Self {
            status: Arc::new(Mutex::new(Status::Connecting)),
            metrics: Arc::new(Mutex::new(None)),
            address: listener.local_addr()?,
        };
        let server = web.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let server = server.clone();
                        tokio::spawn(async move {
                            // 限制不完整浏览器请求的等待时间，不阻塞授权流程。
                            let _ = tokio::time::timeout(
                                Duration::from_secs(5),
                                server.handle(stream),
                            )
                            .await;
                        });
                    }
                    Err(error) => {
                        log::warn!("授权页接受连接失败，1 秒后重试：{error}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        });
        log::info!("本机授权页监听 {}", web.address);
        Ok(web)
    }

    pub fn pending(&self, url: &str, lifetime: Duration) {
        *self.status.lock().unwrap() = Status::Pending {
            url: url.to_owned(),
            expires: Instant::now() + lifetime,
        };
    }

    pub fn connecting(&self) {
        *self.status.lock().unwrap() = Status::Connecting;
    }

    pub fn ready(&self) {
        *self.status.lock().unwrap() = Status::Ready;
    }

    pub fn failed(&self) {
        *self.status.lock().unwrap() = Status::Failed;
    }

    pub fn set_metrics(&self, metrics: Metrics) {
        *self.metrics.lock().unwrap() = Some(metrics);
    }

    async fn handle(&self, mut stream: TcpStream) -> Result<()> {
        let mut request = Vec::new();
        loop {
            let mut buffer = [0; 1024];
            let size = stream.read(&mut buffer).await?;
            if size == 0 {
                return Ok(());
            }
            request.extend_from_slice(&buffer[..size]);
            if request.len() > 8192 {
                return Ok(());
            }
            if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                break;
            }
        }
        let request = String::from_utf8_lossy(&request);
        let mut lines = request.lines();
        let mut first = lines.next().unwrap_or_default().split_whitespace();
        let method = first.next().unwrap_or_default();
        let path = first.next().unwrap_or_default();
        let host = lines.filter_map(|line| line.split_once(':')).find_map(|(key, value)| {
            key.eq_ignore_ascii_case("host").then(|| value.trim())
        });
        // Docker 映射与 SSH 转发可以更改端口，只限制 Host 为回环地址。
        let local_host = host.and_then(|host| host.rsplit_once(':')).is_some_and(|(name, port)| {
            matches!(name, "127.0.0.1" | "localhost" | "[::1]")
                && !port.is_empty()
                && port.bytes().all(|c| c.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port != 0)
        });
        let metrics = self.metrics.lock().unwrap().clone();
        let (code, location, body) = if !local_host {
            ("403 Forbidden", None, "仅允许通过本机地址访问。".to_owned())
        } else if method != "GET" {
            ("405 Method Not Allowed", None, String::new())
        } else if path == "/auth-status" {
            ("200 OK", None, self.status_name().to_owned())
        } else if path == "/metrics" {
            match metrics {
                Some(metrics) => ("200 OK", None, metrics().await),
                None => ("503 Service Unavailable", None, String::new()),
            }
        } else if path != "/" {
            ("404 Not Found", None, String::new())
        } else {
            self.response()
        };
        let location = location.map(|url| format!("Location: {url}\r\n")).unwrap_or_default();
        let content_type = if path == "/auth-status" || path == "/metrics" {
            "text/plain"
        } else {
            "text/html"
        };
        let response = format!(
            "HTTP/1.1 {code}\r\nContent-Type: {content_type}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'\r\nConnection: close\r\n{location}\r\n{body}",
            body.len(),
        );
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await?;
        Ok(())
    }

    fn status_name(&self) -> &'static str {
        match &*self.status.lock().unwrap() {
            Status::Ready => "ready",
            Status::Failed => "failed",
            Status::Pending { expires, .. } if *expires > Instant::now() => "pending",
            _ => "connecting",
        }
    }

    fn response(&self) -> (&'static str, Option<String>, String) {
        let status = self.status.lock().unwrap();
        if let Status::Pending { url, expires } = &*status {
            if *expires > Instant::now() {
                if let Ok(parsed) = reqwest::Url::parse(url) {
                    if matches!(parsed.scheme(), "https" | "http") {
                        return ("302 Found", Some(parsed.to_string()), String::new());
                    }
                }
            }
        }
        let message = match &*status {
            Status::Ready => "飞连代理已启动，当前无需重新授权。",
            Status::Connecting => "正在连接飞连。需要授权时，此页面会自动进入授权流程。",
            Status::Pending { .. } => "正在等待新的授权链接，此页面会自动刷新。",
            Status::Failed => "登录需要人工处理，已停止自动重试。请执行 make corplink logs 查看原因，修正后执行 make corplink stop 和 make corplink start。",
        };
        ("200 OK", None, format!(
            "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"refresh\" content=\"3\"><title>飞连授权</title><h1>飞连授权</h1><p>{message}</p><p>请将本页加入书签，授权失效后打开即可。</p></html>"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn request(web: &AuthWeb, host: &str, path: &str) -> String {
        let mut stream = TcpStream::connect(web.address).await.unwrap();
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    async fn get(web: &AuthWeb, host: &str) -> String {
        request(web, host, "/").await
    }

    #[tokio::test]
    async fn reports_authorization_state_without_exposing_the_ticket() {
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        let host = web.address.to_string();
        assert!(request(&web, &host, "/auth-status").await.ends_with("\r\n\r\nconnecting"));
        web.pending("https://example.com/auth?ticket=secret", Duration::from_secs(180));
        let response = request(&web, &host, "/auth-status").await;
        assert!(response.ends_with("\r\n\r\npending"));
        assert!(!response.contains("secret"));
        web.pending("https://example.com/auth?ticket=expired", Duration::ZERO);
        assert!(request(&web, &host, "/auth-status").await.ends_with("\r\n\r\nconnecting"));
        web.ready();
        assert!(request(&web, &host, "/auth-status").await.ends_with("\r\n\r\nready"));
        web.failed();
        assert!(request(&web, &host, "/auth-status").await.ends_with("\r\n\r\nfailed"));
        assert!(get(&web, &host).await.contains("已停止自动重试"));
    }

    #[tokio::test]
    async fn only_redirects_to_the_current_pending_ticket() {
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        let host = web.address.to_string();
        assert!(get(&web, &host).await.contains("正在连接飞连"));
        web.pending("https://example.com/auth?ticket=first", Duration::from_secs(180));
        assert!(get(&web, &host).await.contains("Location: https://example.com/auth?ticket=first\r\n"));
        web.pending("https://example.com/auth?ticket=second", Duration::from_secs(180));
        let response = get(&web, &host).await;
        assert!(response.contains("ticket=second"));
        assert!(!response.contains("ticket=first"));
        web.connecting();
        assert!(!get(&web, &host).await.contains("Location:"));
        web.ready();
        assert!(get(&web, &host).await.contains("当前无需重新授权"));
    }

    #[tokio::test]
    async fn does_not_redirect_to_expired_or_non_http_links() {
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        let host = web.address.to_string();
        for (url, lifetime) in [
            ("https://example.com/auth?ticket=expired", Duration::ZERO),
            ("javascript:alert(1)", Duration::from_secs(180)),
        ] {
            web.pending(url, lifetime);
            let response = get(&web, &host).await;
            assert!(response.starts_with("HTTP/1.1 200"));
            assert!(!response.contains("Location:"));
            assert!(!response.contains(url));
        }
    }

    #[tokio::test]
    async fn supports_remapped_local_ports_but_rejects_non_loopback_hosts() {
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        web.pending("https://example.com/auth?ticket=secret", Duration::from_secs(180));
        for host in ["127.0.0.1:18081", "localhost:28080", "[::1]:38080"] {
            assert!(get(&web, host).await.starts_with("HTTP/1.1 302"));
            assert!(request(&web, host, "/auth-status").await.ends_with("\r\n\r\npending"));
        }
        for host in ["evil.example:18081", "127.0.0.1.evil.example:18081", "127.0.0.1:0",
                     "localhost:65536", "localhost:+80", "localhost:80/path", "localhost"] {
            let response = get(&web, host).await;
            assert!(response.starts_with("HTTP/1.1 403"));
            assert!(!response.contains("secret"));
        }
    }

    #[tokio::test]
    async fn serves_metrics_only_once_available_and_only_locally() {
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        let host = web.address.to_string();
        assert!(request(&web, &host, "/metrics").await.starts_with("HTTP/1.1 503"));
        web.set_metrics(Arc::new(|| Box::pin(async { "feilian_up 1\n".to_string() })));
        let response = request(&web, &host, "/metrics").await;
        assert!(response.starts_with("HTTP/1.1 200") && response.ends_with("\r\n\r\nfeilian_up 1\n"), "{response}");
        assert!(request(&web, "evil.example:1", "/metrics").await.starts_with("HTTP/1.1 403"));
    }

    #[tokio::test]
    async fn rejects_unrelated_hosts_and_never_caches_tickets() {
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        web.pending("https://example.com/auth?ticket=secret", Duration::from_secs(180));
        let rejected = get(&web, "unrelated.example").await;
        assert!(rejected.starts_with("HTTP/1.1 403"));
        assert!(!rejected.contains("secret"));
        let accepted = get(&web, &web.address.to_string()).await;
        assert!(accepted.contains("Cache-Control: no-store"));
        assert!(accepted.contains("Referrer-Policy: no-referrer"));
    }
}
