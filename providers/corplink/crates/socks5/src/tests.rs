use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use super::*;

/// 测试用建连实现：所有目标都连到本地 `upstream`，或按 `mode` 失败/挂起。
#[derive(Clone)]
struct Local {
    upstream: SocketAddr,
    mode: Mode,
    attempts: Arc<AtomicUsize>,
    dropped: Arc<Notify>,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ok,
    Refused,
    Hang,
}

struct DropNotify(Arc<Notify>);

impl Drop for DropNotify {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

impl Connect for Local {
    async fn resolve(&self, _: &Target) -> io::Result<Vec<SocketAddr>> {
        Ok(vec![self.upstream])
    }

    async fn connect(&self, _: SocketAddr) -> io::Result<TcpStream> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let _guard = DropNotify(self.dropped.clone());
        match self.mode {
            Mode::Ok => TcpStream::connect(self.upstream).await,
            Mode::Refused => Err(io::ErrorKind::ConnectionRefused.into()),
            Mode::Hang => std::future::pending().await,
        }
    }
}

/// 回显服务：读到 EOF 后回送收到字节的 SHA-256 与长度，再回送数据流本身。
async fn echo_server() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    addr
}

struct Harness {
    addr: SocketAddr,
    server: Arc<Server<Local>>,
    connector: Local,
}

/// 接受连接后既不读取也不关闭，模拟“只接受连接”的上游。
async fn silent_upstream() -> (SocketAddr, Arc<Mutex<Vec<TcpStream>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let held = Arc::new(Mutex::new(Vec::new()));
    let store = held.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            store.lock().unwrap().push(s);
        }
    });
    (addr, held)
}

async fn start_against(upstream: SocketAddr, mode: Mode, options: Options) -> Harness {
    let connector = Local {
        upstream,
        mode,
        attempts: Arc::new(AtomicUsize::new(0)),
        dropped: Arc::new(Notify::new()),
    };
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let server = Server::new(connector.clone(), options);
    tokio::spawn(server.clone().serve(l));
    Harness { addr, server, connector }
}

async fn start(mode: Mode, options: Options) -> Harness {
    start_against(echo_server().await, mode, options).await
}

fn fast_options() -> Options {
    Options {
        retry: RetryPolicy {
            attempt_timeout: Duration::from_secs(1),
            delays: vec![Duration::from_millis(1); 3],
        },
        ..Options::default()
    }
}

async fn greet(s: &mut TcpStream) {
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await.unwrap();
    assert_eq!(r, [5, 0]);
}

fn connect_request(domain: &str, port: u16) -> Vec<u8> {
    let mut b = vec![5, 1, 0, 3, domain.len() as u8];
    b.extend_from_slice(domain.as_bytes());
    b.extend_from_slice(&port.to_be_bytes());
    b
}

async fn read_reply(s: &mut TcpStream) -> u8 {
    let mut r = [0u8; 10];
    s.read_exact(&mut r).await.unwrap();
    assert_eq!((r[0], r[3]), (5, 1));
    r[1]
}

async fn open(addr: SocketAddr) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    greet(&mut s).await;
    s.write_all(&connect_request("gitlab.example.internal", 443)).await.unwrap();
    assert_eq!(read_reply(&mut s).await, 0);
    s
}

#[tokio::test]
async fn large_bodies_round_trip_intact() {
    let h = start(Mode::Ok, fast_options()).await;
    // 两路并发、各 32 MiB，校验内容一致。
    let tasks: Vec<_> = (0..2u8)
        .map(|seed| {
            let addr = h.addr;
            tokio::spawn(async move {
                let s = open(addr).await;
                let (mut r, mut w) = s.into_split();
                let size = 32 << 20;
                let writer = tokio::spawn(async move {
                    let mut hasher = Sha256::new();
                    let chunk: Vec<u8> = (0..65536u32).map(|i| (i as u8) ^ seed).collect();
                    let mut sent = 0;
                    while sent < size {
                        w.write_all(&chunk).await.unwrap();
                        hasher.update(&chunk);
                        sent += chunk.len();
                    }
                    w.shutdown().await.unwrap();
                    hasher.finalize()
                });
                let mut hasher = Sha256::new();
                let mut buf = vec![0u8; 65536];
                let mut got = 0;
                loop {
                    let n = r.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                    got += n;
                }
                assert_eq!(got, size);
                assert_eq!(hasher.finalize(), writer.await.unwrap());
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(h.server.stats().accepted, 2);
}

#[tokio::test]
async fn half_close_delivers_the_response() {
    let h = start(Mode::Ok, fast_options()).await;
    let mut s = open(h.addr).await;
    s.write_all(b"request body").await.unwrap();
    s.shutdown().await.unwrap();
    let mut response = Vec::new();
    s.read_to_end(&mut response).await.unwrap();
    assert_eq!(response, b"request body");
}

#[tokio::test]
async fn upload_continues_after_upstream_fin() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h = start_against(listener.local_addr().unwrap(), Mode::Ok, fast_options()).await;
    let mut client = open(h.addr).await;
    let (mut upstream, _) = listener.accept().await.unwrap();
    upstream.shutdown().await.unwrap();
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    client.write_all(b"after fin").await.unwrap();
    client.shutdown().await.unwrap();
    let mut data = Vec::new();
    upstream.read_to_end(&mut data).await.unwrap();
    assert_eq!(data, b"after fin");
}

/// 客户端彻底断开而上游只接受连接、不再读取或关闭：不能永久占住会话配额。
#[tokio::test]
async fn closed_client_releases_session_when_upstream_stays_silent() {
    let (upstream, _held) = silent_upstream().await;
    let options = Options { half_close_timeout: Duration::from_millis(100), ..fast_options() };
    let h = start_against(upstream, Mode::Ok, options).await;
    let client = open(h.addr).await;
    drop(client);
    let deadline = Instant::now() + Duration::from_secs(3);
    while h.server.stats().active != 0 {
        assert!(Instant::now() < deadline, "会话未释放：{:?}", h.server.stats());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.server.stats().dial_cancelled, 0, "建连已完成，不应计为取消");
}

/// 上游不再读取时，转发任务会阻塞在写；即使此时客户端断开，也必须按写停滞时限释放。
#[tokio::test]
async fn stalled_upstream_write_releases_the_session() {
    let (upstream, _held) = silent_upstream().await;
    let options = Options {
        half_close_timeout: Duration::from_secs(30),
        stall_timeout: Duration::from_millis(100),
        ..fast_options()
    };
    let h = start_against(upstream, Mode::Ok, options).await;
    let mut client = open(h.addr).await;
    let writer = tokio::spawn(async move {
        let chunk = vec![0u8; 1 << 20];
        loop {
            if client.write_all(&chunk).await.is_err() {
                return;
            }
        }
    });
    // 填满客户端与服务端的上游发送缓冲，让转发任务阻塞在写。
    tokio::time::sleep(Duration::from_millis(500)).await;
    writer.abort();
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.server.stats().active != 0 {
        assert!(Instant::now() < deadline, "会话未释放：{:?}", h.server.stats());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 合法的半关闭：客户端关闭写方向后，上游在时限内回包仍必须送达。
#[tokio::test]
async fn half_closed_client_receives_a_delayed_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        s.read_to_end(&mut request).await.unwrap();
        assert_eq!(request, b"request");
        tokio::time::sleep(Duration::from_millis(150)).await;
        s.write_all(b"delayed").await.unwrap();
        s.shutdown().await.unwrap();
    });
    let options = Options { half_close_timeout: Duration::from_secs(1), ..fast_options() };
    let h = start_against(upstream, Mode::Ok, options).await;
    let mut client = open(h.addr).await;
    client.write_all(b"request").await.unwrap();
    client.shutdown().await.unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).await.unwrap();
    assert_eq!(response, b"delayed");
}

#[tokio::test]
async fn optimistic_data_is_not_mistaken_for_disconnect() {
    let h = start(Mode::Ok, fast_options()).await;
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    let mut b = vec![5, 1, 0];
    b.extend(connect_request("192.0.2.5", 80));
    b.extend_from_slice(b"GET / HTTP/1.0\r\n\r\n");
    s.write_all(&b).await.unwrap();
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await.unwrap();
    assert_eq!(read_reply(&mut s).await, 0);
    let mut echoed = [0u8; 18];
    s.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"GET / HTTP/1.0\r\n\r\n");
}

#[tokio::test]
async fn refused_is_reported_without_retry() {
    let h = start(Mode::Refused, fast_options()).await;
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    greet(&mut s).await;
    s.write_all(&connect_request("db.example.internal", 5432)).await.unwrap();
    assert_eq!(read_reply(&mut s).await, Reply::ConnectionRefused as u8);
    assert_eq!(h.connector.attempts.load(Ordering::SeqCst), 1);
    assert_eq!(h.server.stats().dial_failed, 1);
}

#[tokio::test]
async fn client_disconnect_cancels_the_dial() {
    let h = start(Mode::Hang, fast_options()).await;
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    greet(&mut s).await;
    s.write_all(&connect_request("slow.example.internal", 22)).await.unwrap();
    while h.connector.attempts.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(s);
    tokio::time::timeout(Duration::from_secs(2), h.connector.dropped.notified())
        .await
        .expect("建连没有随客户端断开而取消");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let stats = h.server.stats();
    assert_eq!((stats.dial_cancelled, stats.active), (1, 0));
}

#[tokio::test]
async fn unsupported_command_and_address_type() {
    let h = start(Mode::Ok, fast_options()).await;
    // UDP ASSOCIATE
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    greet(&mut s).await;
    s.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
    assert_eq!(read_reply(&mut s).await, Reply::CommandNotSupported as u8);
    // 未知地址类型
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    greet(&mut s).await;
    s.write_all(&[5, 1, 0, 9]).await.unwrap();
    assert_eq!(read_reply(&mut s).await, Reply::AddressTypeNotSupported as u8);
    assert_eq!(h.connector.attempts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn username_password_authentication() {
    let options = Options { credentials: Some(("alice".into(), "s3cret".into())), ..fast_options() };
    let h = start(Mode::Ok, options).await;
    // 只提供无认证方法的客户端被拒绝。
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await.unwrap();
    assert_eq!(r, [5, 0xff]);
    for (pass, status) in [("wrong", 1u8), ("s3cret", 0)] {
        let mut s = TcpStream::connect(h.addr).await.unwrap();
        s.write_all(&[5, 2, 0, 2]).await.unwrap();
        s.read_exact(&mut r).await.unwrap();
        assert_eq!(r, [5, 2]);
        let mut auth = vec![1, 5];
        auth.extend_from_slice(b"alice");
        auth.push(pass.len() as u8);
        auth.extend_from_slice(pass.as_bytes());
        s.write_all(&auth).await.unwrap();
        s.read_exact(&mut r).await.unwrap();
        assert_eq!(r, [1, status]);
        if status == 0 {
            s.write_all(&connect_request("a.example", 1)).await.unwrap();
            assert_eq!(read_reply(&mut s).await, 0);
        }
    }
}

#[tokio::test]
async fn stalled_handshake_times_out() {
    let options = Options { handshake_timeout: Duration::from_millis(50), ..fast_options() };
    let h = start(Mode::Ok, options).await;
    let mut s = TcpStream::connect(h.addr).await.unwrap();
    s.write_all(&[5]).await.unwrap();
    let mut b = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(2), s.read(&mut b)).await.unwrap().unwrap_or(0);
    assert_eq!(n, 0);
}

#[tokio::test]
async fn session_limit_closes_excess_connections() {
    let options = Options { max_sessions: 1, ..fast_options() };
    let h = start(Mode::Ok, options).await;
    let first = open(h.addr).await;
    let mut second = TcpStream::connect(h.addr).await.unwrap();
    let _ = second.write_all(&[5, 1, 0]).await;
    let mut b = [0u8; 2];
    let n = tokio::time::timeout(Duration::from_secs(2), second.read(&mut b)).await.unwrap().unwrap_or(0);
    assert_eq!(n, 0, "超出上限的连接没有被关闭");
    assert_eq!(h.server.stats().rejected, 1);
    drop(first);
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(open(h.addr).await);
}

#[test]
fn error_kinds_map_to_rfc1928_replies() {
    use io::ErrorKind::*;
    for (kind, reply) in [
        (ConnectionRefused, Reply::ConnectionRefused),
        (HostUnreachable, Reply::HostUnreachable),
        (NotFound, Reply::HostUnreachable),
        (NetworkUnreachable, Reply::NetworkUnreachable),
        (TimedOut, Reply::TtlExpired),
        (PermissionDenied, Reply::NotAllowed),
        (Other, Reply::GeneralFailure),
    ] {
        assert_eq!(Reply::from_error(&kind.into()), reply);
    }
}
