//! 建连重试。只重试“对端可能暂时没收到”的失败（超时、复位），连接一旦交给转发就
//! 不再重放；明确的拒绝或不可达立即返回，不让客户端白等。调用方丢弃 future 即取消。

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;

use crate::Target;

#[derive(Clone, Debug)]
pub struct RetryPolicy {
    /// 单次解析或单个地址建连的超时。
    pub attempt_timeout: Duration,
    /// 每次失败后的等待；长度即最大重试次数。
    pub delays: Vec<Duration>,
}

impl Default for RetryPolicy {
    /// 单次 5 秒，失败后等待 1、2、4 秒，最多 4 次尝试（与原 Go 实现一致）。
    fn default() -> Self {
        RetryPolicy {
            attempt_timeout: Duration::from_secs(5),
            delays: vec![Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)],
        }
    }
}

/// 隧道内的建连实现：在隧道内解析域名，从隧道地址发起 TCP 连接。
pub trait Connect: Send + Sync + 'static {
    /// 目标的候选地址，按优先顺序排列。
    fn resolve(&self, target: &Target) -> impl Future<Output = io::Result<Vec<SocketAddr>>> + Send;
    fn connect(&self, addr: SocketAddr) -> impl Future<Output = io::Result<TcpStream>> + Send;
}

/// 值得重试的错误：可能只是报文丢失或对端暂时异常。
pub fn retryable(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(e.kind(), TimedOut | ConnectionReset | ConnectionAborted | Interrupted)
        || matches!(e.raw_os_error(), Some(libc::ENOBUFS | libc::EAGAIN))
}

pub async fn connect_with_retry<C: Connect>(
    connector: &C,
    target: &Target,
    policy: &RetryPolicy,
) -> io::Result<TcpStream> {
    let mut attempt = 0;
    loop {
        let error = match attempt_once(connector, target, policy.attempt_timeout).await {
            Ok(stream) => return Ok(stream),
            Err(e) => e,
        };
        if !retryable(&error) || attempt == policy.delays.len() {
            return Err(io::Error::new(
                error.kind(),
                format!("连接 {target} 尝试 {} 次失败: {error}", attempt + 1),
            ));
        }
        let delay = policy.delays[attempt];
        attempt += 1;
        log::warn!(
            "socks5: 连接 {target} 失败，{}s 后重试（{attempt}/{}）: {error}",
            delay.as_secs_f32(),
            policy.delays.len()
        );
        tokio::time::sleep(delay).await;
    }
}

/// 一次尝试：解析后依次连接每个地址，任一成功即返回；都失败时返回值得重试的错误
/// （若有），否则返回最后一个错误。
async fn attempt_once<C: Connect>(connector: &C, target: &Target, timeout: Duration) -> io::Result<TcpStream> {
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "超时");
    let addrs = tokio::time::timeout(timeout, connector.resolve(target)).await.map_err(|_| timed_out())??;
    let mut error = io::Error::new(io::ErrorKind::NotFound, "没有可用地址");
    for addr in addrs {
        let e = match tokio::time::timeout(timeout, connector.connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => e,
            Err(_) => timed_out(),
        };
        if !retryable(&error) {
            error = e;
        }
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use tokio::net::TcpListener;

    use super::*;

    fn policy() -> RetryPolicy {
        RetryPolicy {
            attempt_timeout: Duration::from_secs(1),
            delays: vec![Duration::from_millis(1), Duration::from_millis(2), Duration::from_millis(4)],
        }
    }

    /// 按脚本依次返回错误，之后连接到本地监听端口。
    struct Scripted {
        errors: Mutex<Vec<io::ErrorKind>>,
        attempts: AtomicUsize,
        hang: bool,
        addr: std::net::SocketAddr,
    }

    impl Scripted {
        async fn new(errors: &[io::ErrorKind]) -> (Arc<Self>, TcpListener) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let s = Scripted {
                errors: Mutex::new(errors.iter().rev().copied().collect()),
                attempts: AtomicUsize::new(0),
                hang: false,
                addr: listener.local_addr().unwrap(),
            };
            (Arc::new(s), listener)
        }
    }

    impl Connect for Arc<Scripted> {
        async fn resolve(&self, target: &Target) -> io::Result<Vec<SocketAddr>> {
            match target {
                Target::Ip(a) => Ok(vec![*a]),
                Target::Domain(..) => Ok(vec![SocketAddr::from(([10, 0, 0, 1], 1)), SocketAddr::from(([10, 0, 0, 2], 1))]),
            }
        }

        async fn connect(&self, _: SocketAddr) -> io::Result<TcpStream> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.hang {
                std::future::pending::<()>().await;
            }
            let next = self.errors.lock().unwrap().pop();
            match next {
                Some(kind) => Err(io::Error::from(kind)),
                None => TcpStream::connect(self.addr).await,
            }
        }
    }

    fn target(port: u16) -> Target {
        Target::Ip(std::net::SocketAddr::from(([192, 0, 2, 18], port)))
    }

    #[tokio::test]
    async fn retries_transient_failures_for_every_port() {
        for port in [22, 443, 5432, 18080] {
            use io::ErrorKind::ConnectionReset;
            let (c, _listener) = Scripted::new(&[ConnectionReset, ConnectionReset]).await;
            connect_with_retry(&c, &target(port), &policy()).await.unwrap();
            assert_eq!(c.attempts.load(Ordering::SeqCst), 3);
        }
    }

    #[tokio::test]
    async fn success_is_not_retried() {
        let (c, _listener) = Scripted::new(&[]).await;
        connect_with_retry(&c, &target(1), &policy()).await.unwrap();
        assert_eq!(c.attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn retry_budget_is_bounded() {
        let (c, _listener) = Scripted::new(&[io::ErrorKind::ConnectionReset; 8]).await;
        let e = connect_with_retry(&c, &target(1), &policy()).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
        assert!(e.to_string().contains("尝试 4 次失败"), "{e}");
        assert_eq!(c.attempts.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn definite_failures_return_immediately() {
        use io::ErrorKind::*;
        for kind in [ConnectionRefused, HostUnreachable, NetworkUnreachable, NotFound, PermissionDenied] {
            let (c, _listener) = Scripted::new(&[kind]).await;
            let e = connect_with_retry(&c, &target(1), &policy()).await.unwrap_err();
            assert_eq!(e.kind(), kind);
            assert_eq!(c.attempts.load(Ordering::SeqCst), 1, "{kind:?} 被重试");
        }
    }

    #[tokio::test]
    async fn attempt_timeout_is_retried() {
        let (c, _listener) = Scripted::new(&[]).await;
        let mut c = Arc::try_unwrap(c).ok().unwrap();
        c.hang = true;
        let c = Arc::new(c);
        let mut p = policy();
        p.attempt_timeout = Duration::from_millis(5);
        let e = connect_with_retry(&c, &target(1), &p).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert_eq!(c.attempts.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn dropping_the_future_cancels_during_backoff() {
        let (c, _listener) = Scripted::new(&[io::ErrorKind::ConnectionReset; 2]).await;
        let mut p = policy();
        p.delays = vec![Duration::from_secs(3600)];
        let r = tokio::time::timeout(Duration::from_millis(50), connect_with_retry(&c, &target(1), &p)).await;
        assert!(r.is_err());
        assert_eq!(c.attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn falls_back_to_the_next_address_within_one_attempt() {
        let (c, _listener) = Scripted::new(&[io::ErrorKind::ConnectionRefused]).await;
        let target = Target::Domain("multi.example.internal".into(), 443);
        connect_with_retry(&c, &target, &policy()).await.unwrap();
        assert_eq!(c.attempts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn concurrent_requests_have_independent_budgets() {
        let (c, _listener) = Scripted::new(&[io::ErrorKind::ConnectionReset; 64]).await;
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let c = c.clone();
                tokio::spawn(async move { connect_with_retry(&c, &target(1), &policy()).await })
            })
            .collect();
        for t in tasks {
            assert_eq!(t.await.unwrap().unwrap_err().kind(), io::ErrorKind::ConnectionReset);
        }
        assert_eq!(c.attempts.load(Ordering::SeqCst), 32);
    }
}
