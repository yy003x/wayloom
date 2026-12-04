//! 对模拟的飞连服务端走一遍完整流程：会话失效 → 重新授权 → 选点 → 建连 → 断开上报；
//! 以及账号密码登录的成功、拒绝、需要额外验证与会话失效后的自动重登。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use feilian_control::auth_web::AuthWeb;
use feilian_control::config::{Config, State};
use feilian_control::login::{Login, NeedsAttention};
use feilian_control::session::Session;
use feilian_control::vpn::Protocol;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

async fn read_request(s: &mut tokio::net::TcpStream) -> Option<Request> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        let n = s.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.split('?').next()?.to_string();
    let headers: Vec<(String, String)> =
        lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let len: usize = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).map_or(0, |(_, v)| v.parse().unwrap());
    while buf.len() < end + 4 + len {
        let n = s.read(&mut chunk).await.ok()?;
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).to_string();
    Some(Request { method, path, headers, body })
}

struct Mock {
    port: u16,
    log: Arc<Mutex<Vec<Request>>>,
}

async fn mock() -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::<Request>::new()));
    let state = log.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let state = state.clone();
            tokio::spawn(async move {
                while let Some(req) = read_request(&mut s).await {
                    let lists = state.lock().unwrap().iter().filter(|r| r.path == "/api/vpn/list").count();
                    state.lock().unwrap().push(req.clone());
                    let mut cookie = None;
                    let body: Value = match req.path.as_str() {
                        "/api/login/setting" => json!({"code": 0, "data": {"login_orders": ["feilian", "lark"]}}),
                        "/api/tpslogin/link" => {
                            cookie = Some("csrf-token=csrf1; Max-Age=3600; Path=/");
                            json!({"code": 0, "data": [
                                {"alias": "dingtalk", "login_url": "https://example.com/d", "token": "x"},
                                {"alias": "lark", "login_url": "https://open.feishu.cn/auth?ticket=secret", "token": "tok"}]})
                        }
                        "/api/tpslogin/token/check" => {
                            assert_eq!(serde_json::from_str::<Value>(&req.body).unwrap(), json!({"token": "tok"}));
                            json!({"code": 0, "data": {"url": "otpauth://totp/gil:me?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"}})
                        }
                        // 第一次列节点时会话已失效。
                        "/api/vpn/list" if lists == 0 => json!({"code": 101, "message": "请重新登录", "data": {}}),
                        "/api/vpn/list" => json!({"code": 0, "data": [
                            {"ip": "127.0.0.1", "api_port": port, "vpn_port": 7245, "protocol_mode": 2, "en_name": "Other"},
                            {"ip": "127.0.0.1", "api_port": port, "vpn_port": 7245, "protocol_mode": 1, "en_name": "Cloud VPN"},
                            {"ip": "127.0.0.1", "api_port": port, "vpn_port": 7245, "protocol_mode": 3, "en_name": "Cloud VPN"}]}),
                        "/vpn/ping" => {
                            cookie = Some("vpn-token=jwt.token.1; Max-Age=3600; Path=/");
                            json!({"code": 0})
                        }
                        "/vpn/conn" => json!({"code": 0, "data": {
                            "ip": "100.64.0.2", "ipv6": "", "ip_mask": "19",
                            "public_key": "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=",
                            "setting": {"vpn_mtu": 1400, "vpn_dns": "198.18.0.2",
                                "vpn_route_full": ["0.0.0.0/0"], "vpn_route_split": ["198.18.0.0/16"],
                                "ip_nats": [{"ips": ["198.19.0.0/16"], "nat_ip": "169.254.42.1"}]}}}),
                        "/vpn/report" => json!({"code": 0, "data": {}}),
                        other => panic!("unexpected {other}"),
                    };
                    let body = body.to_string();
                    let cookie = cookie.map(|c| format!("Set-Cookie: {c}\r\n")).unwrap_or_default();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nDate: Tue, 27 Oct 2026 03:00:00 GMT\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    s.write_all(resp.as_bytes()).await.unwrap();
                }
            });
        }
    });
    Mock { port, log }
}

enum Reply {
    Json(u16, String),
    /// 延迟响应，用于验证客户端超时。
    Delay(Duration),
}

/// 按请求路径返回脚本化响应；记录每个路径被请求的次数。
async fn scripted<F>(handler: F) -> (u16, Arc<Mutex<Vec<String>>>)
where
    F: Fn(&Request) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let state = log.clone();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let state = state.clone();
            let handler = handler.clone();
            tokio::spawn(async move {
                while let Some(req) = read_request(&mut s).await {
                    state.lock().unwrap().push(req.path.clone());
                    let reply = handler(&req);
                    let (status, body) = match reply {
                        Reply::Json(status, body) => (status, body),
                        Reply::Delay(delay) => {
                            tokio::time::sleep(delay).await;
                            (200, r#"{"code":0,"data":{}}"#.to_string())
                        }
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nDate: Tue, 27 Oct 2026 03:00:00 GMT\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if s.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, log)
}

fn session_config(port: u16) -> (std::path::PathBuf, Config) {
    let dir = std::env::temp_dir().join(format!("feilian-fault-{}-{port}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.json");
    std::fs::write(
        &file,
        json!({
            "company_name": "example", "server": format!("http://127.0.0.1:{port}"),
            "platform": "lark", "state": "Login", "vpn_server_name": "Cloud VPN",
            "route_mode": "full", "device_name": "测试设备"
        })
        .to_string(),
    )
    .unwrap();
    let conf = Config::load(&file).unwrap();
    (dir, conf)
}

fn authorize_replies(req: &Request) -> Reply {
    let body = match req.path.as_str() {
        "/api/login/setting" => json!({"code": 0, "data": {"login_orders": ["lark"]}}),
        "/api/tpslogin/link" => json!({"code": 0, "data": [
            {"alias": "lark", "login_url": "https://example.com/auth", "token": "tok"}]}),
        "/api/tpslogin/token/check" => {
            json!({"code": 0, "data": {"url": "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"}})
        }
        other => panic!("unexpected {other}"),
    };
    Reply::Json(200, body.to_string())
}

#[tokio::test]
async fn malformed_node_list_fails_without_echoing_the_response() {
    let secret = "credential-in-malformed-body";
    let (port, _log) = scripted(move |req| match req.path.as_str() {
        // code 与 data 的类型都不对，且正文中包含不得回显的内容。
        "/api/vpn/list" => Reply::Json(200, format!(r#"{{"code":0,"data":"{secret}"}}"#)),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, conf) = session_config(port);
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, Login::Tps).unwrap();
    let error = session.connect().await.unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("响应格式不符合预期"), "{text}");
    assert!(!text.contains(secret), "错误回显了服务端正文：{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn server_error_on_node_list_preserves_authorization() {
    let (port, log) = scripted(move |req| match req.path.as_str() {
        "/api/vpn/list" => Reply::Json(500, r#"{"code":0,"data":[]}"#.into()),
        "/api/login/setting" => Reply::Json(500, r#"{"code":0,"data":{}}"#.into()),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, conf) = session_config(port);
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, Login::Tps).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(format!("{error:#}").contains("HTTP 500"), "{error:#}");
    let paths = log.lock().unwrap().clone();
    assert_eq!(paths.iter().filter(|p| *p == "/api/vpn/list").count(), 1);
    assert_eq!(paths.iter().filter(|p| *p == "/api/login/setting").count(), 0);
    assert_eq!(session_state(&dir), "Login", "服务端临时故障不得清除登录态");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn repeated_logged_out_retries_exactly_once() {
    let (port, log) = scripted(move |req| match req.path.as_str() {
        "/api/vpn/list" => Reply::Json(200, r#"{"code":101,"message":"请重新登录","data":{}}"#.into()),
        _ => authorize_replies(req),
    })
    .await;
    let (dir, conf) = session_config(port);
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, Login::Tps).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(format!("{error:#}").contains("code=101"), "{error:#}");
    let paths = log.lock().unwrap().clone();
    assert_eq!(paths.iter().filter(|p| *p == "/api/vpn/list").count(), 2, "{paths:?}");
    assert_eq!(paths.iter().filter(|p| *p == "/api/login/setting").count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn slow_control_plane_response_times_out() {
    let (port, _log) = scripted(move |req| match req.path.as_str() {
        "/api/vpn/list" => Reply::Delay(Duration::from_secs(30)),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, conf) = session_config(port);
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, Login::Tps).unwrap();
    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(15), session.connect()).await;
    let error = result.expect("HTTP 客户端没有在 10 秒后超时").unwrap_err();
    assert!(started.elapsed() >= Duration::from_secs(9), "{:?}", started.elapsed());
    assert!(!format!("{error:#}").contains("credential"), "{error:#}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn connection_closed_mid_response_is_reported_without_body_contents() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let _ = read_request(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\nshort-secret")
            .await
            .unwrap();
        // 关闭连接，正文不完整。
    });
    let (dir, conf) = session_config(port);
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, Login::Tps).unwrap();
    let error = session.connect().await.unwrap_err();
    let text = format!("{error:#}");
    assert!(!text.contains("short-secret"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

fn session_state(dir: &std::path::Path) -> String {
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    saved["state"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn reauthorizes_selects_node_connects_and_reports() {
    let m = mock().await;
    let dir = std::env::temp_dir().join(format!("feilian-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.json");
    std::fs::write(
        &file,
        json!({
            "company_name": "example", "server": format!("http://127.0.0.1:{}", m.port), "platform": "lark",
            "state": "Login", "vpn_server_name": "Cloud VPN", "route_mode": "full", "device_name": "测试设备"
        })
        .to_string(),
    )
    .unwrap();
    let conf = Config::load(&file).unwrap();
    let public_key = conf.public_key().to_string();
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, Login::Tps).unwrap();
    let vpn = session.connect().await.unwrap();

    assert_eq!(vpn.v4.to_string(), "100.64.0.2");
    assert_eq!(vpn.endpoint.to_string(), "127.0.0.1:7245");
    assert_eq!(vpn.protocol, Protocol::Tcp, "应跟随所选节点的 protocol_mode");
    assert_eq!(vpn.peer_key, [2; 32]);
    let routes: Vec<String> = vpn.routes.iter().map(ToString::to_string).collect();
    assert!(!routes.is_empty());
    assert!(!vpn.routes.iter().any(|n| n.contains(vpn.endpoint.ip())), "网关端点必须排除");
    assert!(vpn.routes.iter().any(|n| n.contains("198.19.1.1".parse().unwrap())));

    session.disconnect(&vpn).await.unwrap();

    let log = m.log.lock().unwrap().clone();
    let paths: Vec<&str> = log.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/api/vpn/list",
            "/api/login/setting",
            "/api/tpslogin/link",
            "/api/tpslogin/token/check",
            "/api/vpn/list",
            "/vpn/ping",
            "/vpn/conn",
            "/vpn/report"
        ]
    );
    let list = &log[4];
    assert!(list.header("sign").unwrap().starts_with("v1;CAEY/gMi"), "节点列表请求缺少签名");
    assert_eq!(list.header("csrf-token"), Some("csrf1"));
    assert!(list.header("cookie").unwrap().contains("device_id="));
    let conn = &log[6];
    assert_eq!(conn.method, "POST");
    assert_eq!(conn.header("jwt-token"), Some("jwt.token.1"));
    assert!(conn.header("sign").unwrap().starts_with("v1;CAEYngQi"));
    let body: Value = serde_json::from_str(&conn.body).unwrap();
    assert_eq!(body["public_key"], public_key.as_str());
    assert_eq!(body["otp"].as_str().unwrap().len(), 6);
    let report: Value = serde_json::from_str(&log[7].body).unwrap();
    assert_eq!(report, json!({"ip": "100.64.0.2/19", "public_key": public_key, "mode": "Full", "type": "101"}));

    let saved = Config::load(&file).unwrap();
    assert_eq!(saved.state, Some(State::Login));
    assert_eq!(saved.code.as_deref(), Some("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"));
    let cookies = std::fs::read_to_string(dir.join("corplink_cookies.json")).unwrap();
    assert!(cookies.contains("vpn-token") && cookies.contains("csrf-token"), "{cookies}");
    std::fs::remove_dir_all(&dir).unwrap();
}

const PASSWORD: &str = "pass-word-must-not-leak";
/// PASSWORD 的 v1 密文（AES-256-CBC，见 login.rs），由宿主机 openssl enc 独立计算。
const ENCRYPTED: &str = "37bad13aae1b3129beb008406765d00b6e11eda39ad230886d5aea10c77315da";

fn password_login() -> Login {
    Login::parse("password", "me@example.com".into(), PASSWORD.into()).unwrap()
}

fn password_setting() -> Reply {
    Reply::Json(200, json!({"code": 0, "data": {
        "login_version": "v1", "login_orders": ["feilian", "lark"], "login_account": ["email", "mobile"],
        "login_verify_type": ["password"], "password_encrypted": true}}).to_string())
}

/// 校验 v1 登录请求，返回服务端的登录响应。
fn check_login(req: &Request, reply: Value) -> Reply {
    let body: Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(
        body,
        json!({"login_scene": "feilian", "account_type": "email", "account": "me@example.com", "password": ENCRYPTED})
    );
    Reply::Json(200, reply.to_string())
}

fn otp_reply() -> Reply {
    Reply::Json(200, json!({"code": 0, "data": {"url": "otpauth://totp/x?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"}}).to_string())
}

fn count(log: &Arc<Mutex<Vec<String>>>, path: &str) -> usize {
    log.lock().unwrap().iter().filter(|p| *p == path).count()
}

fn set_state(dir: &std::path::Path, state: &str) -> Config {
    let file = dir.join("config.json");
    let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    saved["state"] = state.into();
    std::fs::write(&file, saved.to_string()).unwrap();
    Config::load(&file).unwrap()
}

#[tokio::test]
async fn password_login_renews_an_expired_session_without_persisting_the_password() {
    let lists = Arc::new(AtomicUsize::new(0));
    let seen = lists.clone();
    let (port, log) = scripted(move |req| match req.path.as_str() {
        // 第一次会话已失效；重新登录后返回空节点列表，流程在选点处结束。
        "/api/vpn/list" if seen.fetch_add(1, Ordering::SeqCst) == 0 => {
            Reply::Json(200, r#"{"code":101,"message":"请重新登录","data":{}}"#.into())
        }
        "/api/vpn/list" => Reply::Json(200, r#"{"code":0,"data":[]}"#.into()),
        "/api/login/setting" => password_setting(),
        "/api/v1/login" => check_login(req, json!({"code": 0, "data": {"result": "success", "next": {"action": "GoToLink"}}})),
        "/api/v2/p/otp" => otp_reply(),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, conf) = session_config(port);
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, password_login()).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(format!("{error:#}").contains("没有可用节点"), "{error:#}");
    assert_eq!(count(&log, "/api/v1/login"), 1);
    assert_eq!(count(&log, "/api/tpslogin/link"), 0, "密码模式不得进入 TPS 授权");
    assert_eq!(session_state(&dir), "Login");
    let saved = std::fs::read_to_string(dir.join("config.json")).unwrap();
    assert!(saved.contains("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"), "应保存 2FA 密钥");
    assert!(!saved.contains(PASSWORD) && !saved.contains(ENCRYPTED), "密码不得写入 config.json");
    std::fs::remove_dir_all(dir).unwrap();
}

/// 每种需要人工处理的登录结果都只请求一次登录接口，错误不回显服务端消息或凭据。
#[tokio::test]
async fn password_login_failures_that_need_a_human_are_not_retried() {
    let cases: Vec<(&str, Reply, &str)> = vec![
        ("rejected", Reply::Json(200, json!({"code": 1003, "message": "me@example.com 密码错误"}).to_string()), "code=1003"),
        ("http-401", Reply::Json(401, json!({"code": 0, "message": "me@example.com"}).to_string()), "HTTP 401"),
        ("mfa", Reply::Json(200, json!({"code": 0, "data": {"result": "need_mfa", "next": {"action": "VerifySms"}}}).to_string()), "result=need_mfa"),
    ];
    for (name, reply, expected) in cases {
        let reply = Arc::new(Mutex::new(Some(reply)));
        let (port, log) = scripted(move |req| match req.path.as_str() {
            "/api/login/setting" => password_setting(),
            "/api/v1/login" => {
                check_login(req, json!({}));
                reply.lock().unwrap().take().expect("登录接口被重复调用")
            }
            other => panic!("unexpected {other}"),
        })
        .await;
        let (dir, _) = session_config(port);
        let conf = set_state(&dir, "Init");
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        let mut session = Session::new(conf, web, password_login()).unwrap();
        let error = session.connect().await.unwrap_err();
        let text = format!("{error:#}");
        assert!(error.is::<NeedsAttention>(), "{name}: {text}");
        assert!(text.contains(expected), "{name}: {text}");
        for secret in ["me@example.com", PASSWORD, ENCRYPTED, "密码错误"] {
            assert!(!text.contains(secret), "{name} 回显了 {secret}：{text}");
        }
        assert_eq!(count(&log, "/api/v1/login"), 1, "{name}");
        assert_eq!(session_state(&dir), "Init", "{name}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn password_login_checks_server_support_before_sending_credentials() {
    let (port, log) = scripted(move |req| match req.path.as_str() {
        "/api/login/setting" => Reply::Json(200, json!({"code": 0, "data": {
            "login_version": "v2", "login_orders": ["feilian"], "password_encrypted": true}}).to_string()),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, _) = session_config(port);
    let conf = set_state(&dir, "Init");
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, password_login()).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(error.is::<NeedsAttention>() && format!("{error:#}").contains("v2"), "{error:#}");
    assert_eq!(count(&log, "/api/v1/login"), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn password_login_server_errors_are_transient() {
    let (port, log) = scripted(move |req| match req.path.as_str() {
        "/api/login/setting" => password_setting(),
        "/api/v1/login" => Reply::Json(503, "{}".into()),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, _) = session_config(port);
    let conf = set_state(&dir, "Init");
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, password_login()).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(!error.is::<NeedsAttention>(), "5xx 应退出后由 Docker 重启重试：{error:#}");
    assert_eq!(count(&log, "/api/v1/login"), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn password_login_continues_when_the_2fa_secret_is_unavailable() {
    let (port, log) = scripted(move |req| match req.path.as_str() {
        "/api/login/setting" => password_setting(),
        "/api/v1/login" => check_login(req, json!({"code": 0, "data": {"result": "success", "next": {"action": "GoToLink", "can_skip": false}}})),
        "/api/v2/p/otp" => Reply::Json(400, "{}".into()),
        "/api/vpn/list" => Reply::Json(200, r#"{"code":0,"data":[]}"#.into()),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, _) = session_config(port);
    let mut conf = set_state(&dir, "Init");
    conf.code = Some("JBSWY3DPEHPK3PXP".into());
    conf.save().unwrap();
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, password_login()).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(format!("{error:#}").contains("没有可用节点"), "应继续到选点：{error:#}");
    assert_eq!(count(&log, "/api/v1/login"), 1);
    assert_eq!(session_state(&dir), "Login");
    assert!(Config::load(dir.join("config.json")).unwrap().code.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn fresh_password_session_rejected_by_the_server_stops_instead_of_logging_in_again() {
    let (port, log) = scripted(move |req| match req.path.as_str() {
        "/api/vpn/list" => Reply::Json(200, r#"{"code":101,"message":"请重新登录","data":{}}"#.into()),
        "/api/login/setting" => password_setting(),
        "/api/v1/login" => check_login(req, json!({"code": 0, "data": {}})),
        "/api/v2/p/otp" => otp_reply(),
        other => panic!("unexpected {other}"),
    })
    .await;
    let (dir, _) = session_config(port);
    let conf = set_state(&dir, "Init");
    let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
    let mut session = Session::new(conf, web, password_login()).unwrap();
    let error = session.connect().await.unwrap_err();
    assert!(error.is::<NeedsAttention>() && format!("{error:#}").contains("会话不可用"), "{error:#}");
    assert_eq!(count(&log, "/api/v1/login"), 1);
    assert_eq!(count(&log, "/api/vpn/list"), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 运行中明确失效才清除登录态，避免 5xx/限流/接口错误诱发重复登录。
#[tokio::test]
async fn runtime_session_check_invalidates_only_explicit_rejections() {
    for (status, code, expired) in [(200, 0, false), (200, 101, true),
        (401, 0, true), (403, 0, true), (503, 0, false), (429, 0, false), (404, 0, false)] {
        let (port, log) = scripted(move |req| {
            assert_eq!(req.path, "/api/vpn/list");
            assert!(req.header("sign").is_some());
            Reply::Json(status, json!({"code": code, "data": []}).to_string())
        }).await;
        let (dir, conf) = session_config(port);
        let web = AuthWeb::start("127.0.0.1:0").await.unwrap();
        let mut session = Session::new(conf, web, password_login()).unwrap();
        let result = session.check_session().await;
        if expired {
            assert!(!result.unwrap());
            assert_eq!(session_state(&dir), "Init");
        } else {
            assert_eq!(session_state(&dir), "Login");
            if status == 200 { assert!(result.unwrap()); } else { assert!(result.is_err()); }
        }
        assert_eq!(count(&log, "/api/v1/login"), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
