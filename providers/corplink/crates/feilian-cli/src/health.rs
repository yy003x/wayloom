//! 运行期检测：数据面连续三轮全部失败才重连；控制面只在明确拒绝会话时重登。
use std::future::Future;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::Duration;

use anyhow::{ensure, Result};
use feilian_control::session::Session;
use feilian_socks5::Server;
use feilian_tunnel::Dialer;
use tokio::task::JoinSet;
use url::Url;

const INTERVAL: Duration = Duration::from_secs(60);
const FAILURE_LIMIT: usize = 3;

pub fn urls(value: &str) -> Result<Vec<String>> {
    value.split_whitespace().map(|s| {
        let url = Url::parse(s)?;
        ensure!(matches!(url.scheme(), "http" | "https") && url.host().is_some()
            && url.username().is_empty() && url.password().is_none(),
            "FEILIAN_PROBE_URLS 需要不含凭据的 http/https 地址");
        Ok(s.to_string())
    }).collect()
}

pub async fn watch_data(server: Arc<Server<Dialer>>, urls: Vec<String>, failures: Arc<AtomicUsize>) {
    if urls.is_empty() {
        log::warn!("FEILIAN_PROBE_URLS 为空，运行期数据面检测已禁用");
        std::future::pending::<()>().await;
    }
    watch(|| round(server.clone(), &urls), &failures).await;
    log::error!("公司地址连续 {FAILURE_LIMIT} 轮全部不可达，退出并重建隧道");
}

/// 并发探测；任一地址可达即证明隧道仍可用，并取消其余探测。
async fn round(server: Arc<Server<Dialer>>, urls: &[String]) -> bool {
    let mut tasks = JoinSet::new();
    for url in urls {
        let (server, url) = (server.clone(), url.clone());
        tasks.spawn(async move {
            matches!(tokio::time::timeout(super::PROBE_TIMEOUT, super::probe(server.connector(), &url)).await, Ok(Ok(_)))
        });
    }
    while let Some(result) = tasks.join_next().await {
        if matches!(result, Ok(true)) {
            return true;
        }
    }
    false
}

async fn watch<F, Fut>(mut probe: F, failures: &AtomicUsize)
where F: FnMut() -> Fut, Fut: Future<Output = bool> {
    loop {
        // 上一轮结束后再等待，避免慢探测或休眠唤醒后补跑积压的周期。
        tokio::time::sleep(INTERVAL).await;
        let healthy = probe().await;
        if healthy {
            if failures.swap(0, Ordering::Relaxed) > 0 {
                log::info!("公司地址探测恢复");
            }
        } else {
            let count = failures.fetch_add(1, Ordering::Relaxed) + 1;
            log::warn!("公司地址探测全部失败（{count}/{FAILURE_LIMIT}）");
            if count >= FAILURE_LIMIT { return; }
        }
    }
}

pub async fn watch_session(session: &mut Session) {
    loop {
        tokio::time::sleep(INTERVAL).await;
        match session.check_session().await {
            Ok(false) => {
                log::warn!("运行期会话已失效，退出后自动重新登录与建连");
                return;
            }
            Ok(true) => {}
            Err(e) => log::warn!("会话检查暂未成功，保留当前隧道：{e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn reconnects_only_after_three_consecutive_failures() {
        let failures = AtomicUsize::new(0);
        let mut results = [false, false, true, false, false, false].into_iter();
        let start = tokio::time::Instant::now();
        watch(|| {
            let result = results.next().expect("不得提前重连或额外探测");
            std::future::ready(result)
        }, &failures).await;
        assert_eq!(failures.load(Ordering::Relaxed), 3);
        assert_eq!(start.elapsed(), INTERVAL * 6);
        assert!(results.next().is_none());
    }

    #[test]
    fn accepts_only_http_targets_without_credentials() {
        assert_eq!(urls("http://192.0.2.5/ https://example.com/").unwrap().len(), 2);
        assert!(urls("").unwrap().is_empty());
        for value in ["ftp://example.com", "http://user:secret@example.com", "bad"] {
            assert!(urls(value).is_err());
        }
    }

    #[tokio::test]
    async fn a_working_target_keeps_tunnel_healthy_when_another_service_fails() {
        use feilian_socks5::Options;
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/health", listener.local_addr().unwrap());
        let response = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0; 512];
            let n = stream.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("GET /health HTTP/1.1"));
            stream.write_all(b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        });
        let dialer = Dialer::new("127.0.0.1".parse().unwrap(), None, &[],
            vec!["127.0.0.0/8".parse().unwrap()]).unwrap();
        let server = Server::new(dialer, Options::default());
        // 第一个地址不在允许路由内；第二个必须真正发 HTTP 请求并收到响应。
        assert!(round(server, &["http://192.0.2.1/".into(), url]).await);
        response.await.unwrap();
    }
}
