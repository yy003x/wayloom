//! P0-2 回归：accept 遇到 EMFILE 后服务必须自行恢复，而不是永久停止。
//! 需要调整本进程的 RLIMIT_NOFILE，因此独立成一个测试二进制。

use std::fs::File;
use std::io;
use std::time::Duration;

use feilian_socks5::{Connect, Options, Server, Target};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Never;

impl Connect for Never {
    async fn resolve(&self, _: &Target) -> io::Result<Vec<std::net::SocketAddr>> {
        Ok(vec![])
    }

    async fn connect(&self, _: std::net::SocketAddr) -> io::Result<TcpStream> {
        Err(io::ErrorKind::ConnectionRefused.into())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn accept_recovers_after_fd_exhaustion() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Server::new(Never, Options::default());
    tokio::spawn(server.clone().serve(listener));

    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    let lowered = libc::rlimit { rlim_cur: 256.min(limit.rlim_max), rlim_max: limit.rlim_max };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &lowered) }, 0);

    // 占满描述符，只留一个给客户端 socket：服务端 accept 时必然 EMFILE。
    let mut hogs = Vec::new();
    while let Ok(f) = File::open("/dev/null") {
        hogs.push(f);
    }
    hogs.pop();
    let mut client = TcpStream::connect(addr).await.unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    while server.stats().accept_errors == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(server.stats().accepted, 0);

    drop(hogs);
    let mut reply = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(5), client.read_exact(&mut reply))
        .await
        .expect("描述符释放后服务没有恢复")
        .unwrap();
    assert_eq!(reply, [5, 0]);
    assert_eq!(server.stats().accepted, 1);
    unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
}
