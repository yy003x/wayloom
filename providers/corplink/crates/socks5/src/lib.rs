//! SOCKS5 服务端（RFC 1928，可选 RFC 1929 用户名密码认证），只支持 TCP CONNECT。
//!
//! 稳定性约束：
//! - accept 遇到 EMFILE 等资源错误时退避重试，不会悄悄停止服务；其他错误交给调用方，
//!   由进程退出后的 Docker 重启恢复。
//! - 握手有超时，并发会话与并发建连都有上限。
//! - 建连期间客户端断开即取消建连；明确的拒绝不重试。

mod retry;

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

pub use retry::{connect_with_retry, retryable, Connect, RetryPolicy};

/// 客户端请求的目标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Ip(SocketAddr),
    Domain(String, u16),
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Target::Ip(a) => write!(f, "{a}"),
            Target::Domain(d, p) => write!(f, "{d}:{p}"),
        }
    }
}

#[derive(Clone)]
pub struct Options {
    /// 用户名与密码；为 `None` 时不要求认证。
    pub credentials: Option<(String, String)>,
    /// 同时服务的会话上限，超出的连接被立即关闭。
    pub max_sessions: usize,
    /// 同时进行的建连上限，超出的请求排队等待。
    pub max_dials: usize,
    /// 从接受连接到收到完整请求的时限。
    pub handshake_timeout: Duration,
    pub retry: RetryPolicy,
    /// 每个方向的转发缓冲区大小。
    pub relay_buffer: usize,
    /// 客户端 socket 的内核收发缓冲区。客户端只经过本机 Docker 端口映射，小缓冲不影响
    /// 吞吐；不设上限时，Linux 自动调优会让每条被背压的连接排队数 MiB，计入容器内存上限。
    pub client_socket_buffer: usize,
    /// 客户端关闭写方向后，上游方向持续静默多久就释放会话。客户端彻底断开而上游既不
    /// 发送也不关闭时，转发任务会一直等待；该时限防止会话配额被这类连接长期占住。
    pub half_close_timeout: Duration,
    /// 单个方向一次写入连续停滞多久就关闭会话。上游或客户端不再读取时，写操作会一直
    /// 阻塞，连客户端断开都无法被读到；该时限确保这类连接最终释放。
    pub stall_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            credentials: None,
            // 每条连接双向 relay 为 32 KiB，客户端和上游 TCP 缓冲按 Linux 加倍合计 1.5 MiB。
            // 64 个会话约占 98 MiB，余量留给设备、队列、任务和 DNS。
            max_sessions: 64,
            max_dials: 32,
            handshake_timeout: Duration::from_secs(10),
            retry: RetryPolicy::default(),
            relay_buffer: 16 << 10,
            client_socket_buffer: 128 << 10,
            // 半关闭后上游通常立即回包；5 分钟静默足以覆盖慢响应，同时限制泄露时长。
            half_close_timeout: Duration::from_secs(300),
            stall_timeout: Duration::from_secs(300),
        }
    }
}

#[derive(Default)]
struct Counters {
    accepted: AtomicU64,
    rejected: AtomicU64,
    accept_errors: AtomicU64,
    dial_failed: AtomicU64,
    dial_cancelled: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub accepted: u64,
    pub active: usize,
    /// 因会话数达到上限被关闭的连接。
    pub rejected: u64,
    pub accept_errors: u64,
    pub dial_failed: u64,
    /// 建连期间客户端断开而取消的请求。
    pub dial_cancelled: u64,
}

pub struct Server<C> {
    options: Options,
    connector: C,
    sessions: Arc<Semaphore>,
    dials: Semaphore,
    counters: Counters,
}

/// 资源暂时不足：等待其他连接释放后可恢复。
fn transient_accept_error(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM | libc::ECONNABORTED | libc::EPROTO | libc::EPERM | libc::EINTR)
    ) || matches!(e.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted)
}

const ACCEPT_BACKOFF_MIN: Duration = Duration::from_millis(10);
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(1);
/// 同类警告的最小间隔，避免资源耗尽时刷屏。
const WARN_INTERVAL: Duration = Duration::from_secs(10);

const VERSION: u8 = 5;
const METHOD_NONE: u8 = 0x00;
const METHOD_USERPASS: u8 = 0x02;
const METHOD_UNACCEPTABLE: u8 = 0xff;
const CMD_CONNECT: u8 = 1;
const ATYP_V4: u8 = 1;
const ATYP_DOMAIN: u8 = 3;
const ATYP_V6: u8 = 4;

/// RFC 1928 第 6 节的应答码。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Succeeded = 0,
    GeneralFailure = 1,
    NotAllowed = 2,
    NetworkUnreachable = 3,
    HostUnreachable = 4,
    ConnectionRefused = 5,
    TtlExpired = 6,
    CommandNotSupported = 7,
    AddressTypeNotSupported = 8,
}

impl Reply {
    pub fn from_error(e: &io::Error) -> Reply {
        use io::ErrorKind::*;
        match e.kind() {
            ConnectionRefused => Reply::ConnectionRefused,
            NetworkUnreachable => Reply::NetworkUnreachable,
            HostUnreachable | NotFound => Reply::HostUnreachable,
            TimedOut => Reply::TtlExpired,
            PermissionDenied => Reply::NotAllowed,
            _ => Reply::GeneralFailure,
        }
    }
}

impl<C: Connect> Server<C> {
    pub fn new(connector: C, options: Options) -> Arc<Self> {
        Arc::new(Server {
            sessions: Arc::new(Semaphore::new(options.max_sessions)),
            dials: Semaphore::new(options.max_dials),
            options,
            connector,
            counters: Counters::default(),
        })
    }

    /// 供运行期健康检查复用同一套隧道 DNS 与出站策略。
    pub fn connector(&self) -> &C {
        &self.connector
    }

    pub fn stats(&self) -> Stats {
        let c = &self.counters;
        Stats {
            accepted: c.accepted.load(Ordering::Relaxed),
            active: self.options.max_sessions - self.sessions.available_permits(),
            rejected: c.rejected.load(Ordering::Relaxed),
            accept_errors: c.accept_errors.load(Ordering::Relaxed),
            dial_failed: c.dial_failed.load(Ordering::Relaxed),
            dial_cancelled: c.dial_cancelled.load(Ordering::Relaxed),
        }
    }

    /// 持续服务；只有无法恢复的 accept 错误才返回。
    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> io::Error {
        let mut backoff = ACCEPT_BACKOFF_MIN;
        let mut last_warn: Option<Instant> = None;
        let mut warn = |message: String| {
            if last_warn.is_none_or(|t| t.elapsed() >= WARN_INTERVAL) {
                log::warn!("{message}");
                last_warn = Some(Instant::now());
            }
        };
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(accepted) => {
                    backoff = ACCEPT_BACKOFF_MIN;
                    accepted
                }
                Err(e) if transient_accept_error(&e) => {
                    self.counters.accept_errors.fetch_add(1, Ordering::Relaxed);
                    warn(format!("socks5: accept 失败，{}ms 后重试: {e}", backoff.as_millis()));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(ACCEPT_BACKOFF_MAX);
                    continue;
                }
                Err(e) => return e,
            };
            let Ok(permit) = self.sessions.clone().try_acquire_owned() else {
                self.counters.rejected.fetch_add(1, Ordering::Relaxed);
                warn(format!("socks5: 会话数达到上限 {}，关闭新连接", self.options.max_sessions));
                continue;
            };
            self.counters.accepted.fetch_add(1, Ordering::Relaxed);
            let server = self.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Err(e) = server.session(stream).await {
                    log::debug!("socks5: 会话结束: {e}");
                }
            });
        }
    }

    async fn session(&self, mut client: TcpStream) -> io::Result<()> {
        let sock = socket2::SockRef::from(&client);
        sock.set_recv_buffer_size(self.options.client_socket_buffer)?;
        sock.set_send_buffer_size(self.options.client_socket_buffer)?;
        let _ = client.set_nodelay(true);
        let target = match tokio::time::timeout(self.options.handshake_timeout, self.handshake(&mut client)).await {
            Ok(Ok(Some(target))) => target,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "握手超时")),
        };
        let upstream = match self.dial(&client, &target).await {
            Some(Ok(stream)) => stream,
            Some(Err(e)) => {
                self.counters.dial_failed.fetch_add(1, Ordering::Relaxed);
                log::info!("socks5: {e}");
                let _ = write_reply(&mut client, Reply::from_error(&e), None).await;
                return Ok(());
            }
            None => {
                self.counters.dial_cancelled.fetch_add(1, Ordering::Relaxed);
                log::debug!("socks5: 客户端在建连期间断开，取消连接 {target}");
                return Ok(());
            }
        };
        write_reply(&mut client, Reply::Succeeded, upstream.local_addr().ok()).await?;
        relay(client, upstream, &self.options).await
    }

    /// 建连，同时监视客户端：客户端断开则返回 `None` 并放弃建连。
    async fn dial(&self, client: &TcpStream, target: &Target) -> Option<io::Result<TcpStream>> {
        let work = async {
            let _permit = self.dials.acquire().await.expect("semaphore never closed");
            connect_with_retry(&self.connector, target, &self.options.retry).await
        };
        tokio::pin!(work);
        let mut watch = true;
        loop {
            let mut probe = [0u8; 1];
            tokio::select! {
                r = &mut work => return Some(r),
                r = client.peek(&mut probe), if watch => match r {
                    Ok(0) | Err(_) => return None,
                    // 客户端提前发送了数据，仍在线；不再监视，等待建连结果。
                    Ok(_) => watch = false,
                },
            }
        }
    }

    /// 完成方法协商、认证并读取请求。返回 `None` 表示已向客户端回绝。
    async fn handshake(&self, s: &mut TcpStream) -> io::Result<Option<Target>> {
        let mut head = [0u8; 2];
        s.read_exact(&mut head).await?;
        if head[0] != VERSION {
            return Err(invalid("不是 SOCKS5 请求"));
        }
        let mut methods = vec![0u8; usize::from(head[1])];
        s.read_exact(&mut methods).await?;
        let wanted = if self.options.credentials.is_some() { METHOD_USERPASS } else { METHOD_NONE };
        if !methods.contains(&wanted) {
            s.write_all(&[VERSION, METHOD_UNACCEPTABLE]).await?;
            return Ok(None);
        }
        s.write_all(&[VERSION, wanted]).await?;
        if let Some((user, pass)) = &self.options.credentials {
            let mut ver = [0u8; 2];
            s.read_exact(&mut ver).await?;
            if ver[0] != 1 {
                return Err(invalid("认证子协商版本错误"));
            }
            let mut u = vec![0u8; usize::from(ver[1])];
            s.read_exact(&mut u).await?;
            let mut plen = [0u8; 1];
            s.read_exact(&mut plen).await?;
            let mut p = vec![0u8; usize::from(plen[0])];
            s.read_exact(&mut p).await?;
            // 两项都比较，不因提前返回泄露哪一项错误。
            let ok = constant_time_eq(&u, user.as_bytes()) & constant_time_eq(&p, pass.as_bytes());
            s.write_all(&[1, if ok { 0 } else { 1 }]).await?;
            if !ok {
                return Ok(None);
            }
        }
        let mut req = [0u8; 4];
        s.read_exact(&mut req).await?;
        if req[0] != VERSION {
            return Err(invalid("请求版本错误"));
        }
        let target = match req[3] {
            ATYP_V4 => {
                let mut a = [0u8; 6];
                s.read_exact(&mut a).await?;
                let ip = Ipv4Addr::new(a[0], a[1], a[2], a[3]);
                Target::Ip(SocketAddr::new(IpAddr::V4(ip), u16::from_be_bytes([a[4], a[5]])))
            }
            ATYP_V6 => {
                let mut a = [0u8; 18];
                s.read_exact(&mut a).await?;
                let ip: [u8; 16] = a[..16].try_into().unwrap();
                Target::Ip(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), u16::from_be_bytes([a[16], a[17]])))
            }
            ATYP_DOMAIN => {
                let mut n = [0u8; 1];
                s.read_exact(&mut n).await?;
                let mut d = vec![0u8; usize::from(n[0]) + 2];
                s.read_exact(&mut d).await?;
                let port = u16::from_be_bytes([d[d.len() - 2], d[d.len() - 1]]);
                d.truncate(d.len() - 2);
                let name = String::from_utf8(d).map_err(|_| invalid("域名不是 UTF-8"))?;
                // 一些客户端把 IP 字面量当作域名发送。
                match name.parse::<IpAddr>() {
                    Ok(ip) => Target::Ip(SocketAddr::new(ip, port)),
                    Err(_) => Target::Domain(name, port),
                }
            }
            _ => {
                write_reply(s, Reply::AddressTypeNotSupported, None).await?;
                return Ok(None);
            }
        };
        if req[1] != CMD_CONNECT {
            write_reply(s, Reply::CommandNotSupported, None).await?;
            return Ok(None);
        }
        Ok(Some(target))
    }
}

async fn copy_direction(
    mut read: OwnedReadHalf,
    mut write: OwnedWriteHalf,
    buffer: usize,
    stall_timeout: Duration,
    progress: &AtomicU64,
) -> io::Result<()> {
    let mut buf = vec![0u8; buffer.max(1)];
    loop {
        let n = read.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        tokio::time::timeout(stall_timeout, write.write_all(&buf[..n]))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "转发写入停滞"))??;
        progress.fetch_add(n as u64, Ordering::Relaxed);
    }
    write.shutdown().await
}

/// 双向转发。客户端关闭写方向后，上游方向通常会在读完请求后回包；如果上游既不发送
/// 也不关闭，转发任务会一直等待。此时按 `half_close_timeout` 释放会话，防止客户端
/// 已退出而会话配额被长期占住（例如对端只接受连接但不读取）。
async fn relay(client: TcpStream, upstream: TcpStream, options: &Options) -> io::Result<()> {
    let (client_read, client_write) = client.into_split();
    let (upstream_read, upstream_write) = upstream.into_split();
    let progress = AtomicU64::new(0);
    let to_upstream = copy_direction(
        client_read,
        upstream_write,
        options.relay_buffer,
        options.stall_timeout,
        &progress,
    );
    let to_client = copy_direction(
        upstream_read,
        client_write,
        options.relay_buffer,
        options.stall_timeout,
        &progress,
    );
    tokio::pin!(to_client, to_upstream);
    // FIN 只结束一个方向。另一方向仍有流量时延长等待，写入错误立即返回。
    let mut remaining = tokio::select! {
        result = &mut to_client => { result?; to_upstream }
        result = &mut to_upstream => { result?; to_client }
    };
    loop {
        let before = progress.load(Ordering::Relaxed);
        tokio::select! {
            result = &mut remaining => return result,
            _ = tokio::time::sleep(options.half_close_timeout) => {
                if progress.load(Ordering::Relaxed) == before {
                    return Ok(());
                }
            }
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn write_reply(s: &mut TcpStream, reply: Reply, bound: Option<SocketAddr>) -> io::Result<()> {
    let bound = bound.unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    let mut b = vec![VERSION, reply as u8, 0];
    match bound.ip() {
        IpAddr::V4(ip) => {
            b.push(ATYP_V4);
            b.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            b.push(ATYP_V6);
            b.extend_from_slice(&ip.octets());
        }
    }
    b.extend_from_slice(&bound.port().to_be_bytes());
    s.write_all(&b).await
}

#[cfg(test)]
mod tests;
