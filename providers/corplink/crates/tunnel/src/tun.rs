//! 容器网络命名空间里的 Linux TUN 设备：`IFF_TUN | IFF_NO_PI`，一次读写一个 IP 报文。
//! 非阻塞文件描述符交给 tokio 的 `AsyncFd` 调度。

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use tokio::io::unix::AsyncFd;

pub struct Tun {
    fd: AsyncFd<OwnedFd>,
}

fn check(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

impl Tun {
    /// 打开（必要时创建）名为 `name` 的 TUN 接口。需要 NET_ADMIN 与 /dev/net/tun。
    pub fn open(name: &str) -> io::Result<Tun> {
        let name = CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "接口名含 NUL"))?;
        let bytes = name.as_bytes_with_nul();
        let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
        if bytes.len() > req.ifr_name.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "接口名过长"));
        }
        for (dst, &src) in req.ifr_name.iter_mut().zip(bytes) {
            *dst = src as libc::c_char;
        }
        req.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as libc::c_short;

        let raw = check(unsafe { libc::open(c"/dev/net/tun".as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC) })?;
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        check(unsafe { libc::ioctl(fd.as_raw_fd(), libc::TUNSETIFF, &req) })?;
        // SAFETY: `OwnedFd` 独占该描述符，在 `AsyncFd` 存续期间保持打开且不会更换。
        Ok(Tun { fd: unsafe { AsyncFd::register(fd) }? })
    }

    /// 读出一个报文。返回 0 表示设备已关闭。
    pub async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut ready = self.fd.readable().await?;
            match ready.try_io(|fd| {
                let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                if n < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(n as usize)
                }
            }) {
                Ok(result) => return result,
                Err(_would_block) => continue,
            }
        }
    }

    /// 写入一个完整报文。
    pub async fn send(&self, packet: &[u8]) -> io::Result<()> {
        loop {
            let mut ready = self.fd.writable().await?;
            match ready.try_io(|fd| {
                let n = unsafe { libc::write(fd.as_raw_fd(), packet.as_ptr().cast(), packet.len()) };
                if n < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            }) {
                Ok(result) => return result,
                Err(_would_block) => continue,
            }
        }
    }
}
