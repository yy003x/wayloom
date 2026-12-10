//! 飞连的 TCP 外层：WireGuard 报文经 TCP 传输，每个报文前加 4 字节小端长度
//! （上限 65535）。到网关只有一条连接，断开后由下一次发送重建；接收端只读取完整帧。

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::BytesMut;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;

pub const MAX_SEGMENT_SIZE: usize = 65535;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// 接收队列长度（帧）。读端阻塞时 TCP 背压会传到网关。
const RECV_QUEUE: usize = 1024;

pub fn encode_len(n: usize) -> [u8; 4] {
    (n as u32).to_le_bytes()
}

pub fn decode_len(b: [u8; 4]) -> usize {
    u32::from_le_bytes(b) as usize
}

/// 连接到 `endpoint` 的发送端与接收端。首次发送时建连。
pub fn pair(endpoint: SocketAddr) -> (TcpSend, TcpRecv) {
    let (tx, rx) = mpsc::channel(RECV_QUEUE);
    let shared = Arc::new(Shared { endpoint, writer: Mutex::new(None), recv: tx, generation: AtomicU64::new(0) });
    (TcpSend { shared }, TcpRecv { rx })
}

struct Shared {
    endpoint: SocketAddr,
    /// `None` 时下一次发送重新建连；锁保证整帧写出。
    writer: Mutex<Option<Writer>>,
    recv: mpsc::Sender<BytesMut>,
    generation: AtomicU64,
}

struct Writer {
    half: OwnedWriteHalf,
    buf: Vec<u8>,
    /// 区分新旧连接，避免旧连接的读任务清掉新连接。
    generation: u64,
    reader: JoinHandle<()>,
}

impl Drop for Writer {
    /// 连接被替换或外层关闭时，读任务随之结束，不等对端关闭。
    fn drop(&mut self) {
        self.reader.abort();
    }
}

#[derive(Clone)]
pub struct TcpSend {
    shared: Arc<Shared>,
}

pub struct TcpRecv {
    rx: mpsc::Receiver<BytesMut>,
}

impl TcpSend {
    async fn connect(&self, generation: u64) -> io::Result<Writer> {
        let addr = self.shared.endpoint;
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "连接网关超时"))??;
        stream.set_nodelay(true)?;
        let (mut read, half) = stream.into_split();
        let shared = Arc::downgrade(&self.shared);
        let recv = self.shared.recv.clone();
        let reader = tokio::spawn(async move {
            if let Err(e) = read_frames(&mut read, &recv).await {
                log::debug!("TCP 外层 {addr} 读取结束: {e}");
            }
            drop(recv);
            // 连接已失效：仍是当前连接时清除，让下一次发送重建。
            if let Some(shared) = shared.upgrade() {
                let mut w = shared.writer.lock().await;
                if w.as_ref().is_some_and(|w| w.generation == generation) {
                    *w = None;
                }
            }
        });
        Ok(Writer { half, buf: Vec::with_capacity(4 + 2048), generation, reader })
    }

    pub async fn send(&self, packet: &[u8]) -> io::Result<()> {
        if packet.len() > MAX_SEGMENT_SIZE {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "报文超过 TCP 帧上限"));
        }
        let mut guard = self.shared.writer.lock().await;
        if guard.is_none() {
            let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed);
            *guard = Some(self.connect(generation).await?);
        }
        let w = guard.as_mut().expect("connected above");
        w.buf.clear();
        w.buf.extend_from_slice(&encode_len(packet.len()));
        w.buf.extend_from_slice(packet);
        if let Err(e) = w.half.write_all(&w.buf).await {
            *guard = None;
            return Err(e);
        }
        Ok(())
    }
}

impl TcpRecv {
    /// 下一个完整帧。只有外层已关闭时返回错误。
    pub async fn recv(&mut self) -> io::Result<BytesMut> {
        self.rx.recv().await.ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "TCP 外层已关闭"))
    }
}

async fn read_frames(read: &mut OwnedReadHalf, recv: &mpsc::Sender<BytesMut>) -> io::Result<()> {
    loop {
        let mut header = [0u8; 4];
        read.read_exact(&mut header).await?;
        let size = decode_len(header);
        if size > MAX_SEGMENT_SIZE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("帧长度 {size} 超过上限")));
        }
        let mut buf = BytesMut::zeroed(size);
        read.read_exact(&mut buf).await?;
        if recv.send(buf).await.is_err() {
            // 隧道已关闭。
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn length_prefix_is_little_endian() {
        assert_eq!(encode_len(0x0102), [2, 1, 0, 0]);
        assert_eq!(decode_len([0xff, 0xff, 0, 0]), 65535);
        assert_eq!(decode_len(encode_len(1420)), 1420);
    }

    /// 模拟网关：把收到的帧原样回送。
    async fn echo_gateway() -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                tokio::spawn(async move {
                    let (mut r, mut w) = s.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
        (addr, task)
    }

    #[tokio::test]
    async fn concurrent_frames_remain_intact() {
        let (gw, _task) = echo_gateway().await;
        let (send, mut recv) = pair(gw);
        let senders: Vec<_> = (0..8u8)
            .map(|id| {
                let send = send.clone();
                tokio::spawn(async move {
                    for i in 0..200u16 {
                        let len = 3 + (usize::from(i) * 37) % 1400;
                        let mut b = vec![id; len];
                        b[0..2].copy_from_slice(&i.to_be_bytes());
                        send.send(&b).await.unwrap();
                    }
                })
            })
            .collect();
        for s in senders {
            s.await.unwrap();
        }
        let mut seen = HashSet::new();
        for _ in 0..1600 {
            let p = recv.recv().await.unwrap();
            let i = u16::from_be_bytes([p[0], p[1]]);
            let id = p[p.len() - 1];
            assert_eq!(p.len(), 3 + (usize::from(i) * 37) % 1400, "帧被截断或拼接");
            assert!(p[2..].iter().all(|&b| b == id), "帧内容交错");
            assert!(seen.insert((id, i)));
        }
    }

    #[tokio::test]
    async fn oversized_frame_closes_connection_and_next_send_reconnects() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gw = l.local_addr().unwrap();
        let (send, mut recv) = pair(gw);
        send.send(b"hello").await.unwrap();
        let (mut first, _) = l.accept().await.unwrap();
        let mut frame = [0u8; 9];
        first.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"\x05\0\0\0hello");
        // 网关发来超长帧：客户端关闭这条连接。
        first.write_all(&encode_len(MAX_SEGMENT_SIZE + 1)).await.unwrap();
        let mut b = [0u8; 1];
        assert_eq!(first.read(&mut b).await.unwrap(), 0);
        // 等读任务清除失效连接后，下一次发送建立新连接。
        tokio::time::sleep(Duration::from_millis(50)).await;
        send.send(b"again").await.unwrap();
        let (mut second, _) = l.accept().await.unwrap();
        second.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"\x05\0\0\0again");
        second.write_all(b"\x03\0\0\0abc").await.unwrap();
        assert_eq!(&recv.recv().await.unwrap()[..], b"abc");
    }

    async fn read_one_frame(s: &mut TcpStream) -> Vec<u8> {
        let mut header = [0u8; 4];
        s.read_exact(&mut header).await.unwrap();
        let mut body = vec![0u8; decode_len(header)];
        s.read_exact(&mut body).await.unwrap();
        body
    }

    /// 发送到连接可用为止：连接失效后读任务会清除 writer，下一次发送重建。
    async fn send_until_accepted(send: &TcpSend, listener: &TcpListener, payload: &[u8]) -> TcpStream {
        for _ in 0..20 {
            if send.send(payload).await.is_ok() {
                if let Ok(Ok((stream, _))) = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await {
                    return stream;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("TCP 外层没有重建连接");
    }

    #[tokio::test]
    async fn truncated_frame_closes_connection_and_next_send_reconnects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (send, mut recv) = pair(listener.local_addr().unwrap());
        let mut first = send_until_accepted(&send, &listener, b"one").await;
        assert_eq!(read_one_frame(&mut first).await, b"one");
        // 网关只发半个长度前缀就关闭：读任务必须以错误结束并清除失效连接。
        first.write_all(b"\x05\0").await.unwrap();
        drop(first);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut second = send_until_accepted(&send, &listener, b"two").await;
        assert_eq!(read_one_frame(&mut second).await, b"two");
        second.write_all(b"\x03\0\0\0abc").await.unwrap();
        assert_eq!(&recv.recv().await.unwrap()[..], b"abc");
    }

    #[tokio::test]
    async fn repeated_reconnects_do_not_accumulate_read_tasks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (send, _recv) = pair(listener.local_addr().unwrap());
        let mut warm = send_until_accepted(&send, &listener, b"warm").await;
        assert_eq!(read_one_frame(&mut warm).await, b"warm");
        drop(warm);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let base = tokio::runtime::Handle::current().metrics().num_alive_tasks();

        for _ in 0..50 {
            let mut stream = send_until_accepted(&send, &listener, b"x").await;
            assert_eq!(read_one_frame(&mut stream).await, b"x");
            drop(stream);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let alive = tokio::runtime::Handle::current().metrics().num_alive_tasks();
        assert!(alive <= base + 2, "TCP 外层读任务累积：基线 {base}，结束 {alive}");
    }

    #[tokio::test]
    async fn reconnects_after_remote_close() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (send, _recv) = pair(l.local_addr().unwrap());
        send.send(b"one").await.unwrap();
        let (first, _) = l.accept().await.unwrap();
        drop(first);
        tokio::time::sleep(Duration::from_millis(50)).await;
        send.send(b"two").await.unwrap();
        let (mut second, _) = l.accept().await.unwrap();
        let mut frame = [0u8; 7];
        second.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"\x03\0\0\0two");
    }

    #[tokio::test]
    async fn oversized_packets_are_rejected_before_writing() {
        let (gw, _task) = echo_gateway().await;
        let (send, _recv) = pair(gw);
        let big = vec![0u8; MAX_SEGMENT_SIZE + 1];
        let e = send.send(&big).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn closing_the_tunnel_unblocks_a_backpressured_writer_and_closes_the_connection() {
        // 网关不读取：写入最终阻塞。丢弃发送端与接收端后，读写任务都应结束。
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (send, recv) = pair(l.local_addr().unwrap());
        let writer = tokio::spawn(async move {
            let chunk = vec![0u8; 60000];
            while send.send(&chunk).await.is_ok() {}
        });
        let (mut gateway_side, _) = l.accept().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!writer.is_finished(), "写入没有被背压阻塞");
        writer.abort();
        drop(recv);
        // 发送端已释放：网关一侧读到 EOF（读完积压数据之后）。
        let mut sink = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), gateway_side.read_to_end(&mut sink))
            .await
            .expect("连接没有随隧道关闭")
            .unwrap();
    }
}
