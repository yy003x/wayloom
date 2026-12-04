//! 容器内数据面：内核 TUN + boringtun（用户态 WireGuard）+ Central NAT + 策略路由。
//!
//! SOCKS 出站连接是容器网络命名空间里的普通内核 TCP 连接（BBR、SACK、自动调优），
//! 经 TUN 交给 WireGuard 加密；外层 UDP 或 TCP 由 eth0 发往网关。

mod device;
pub mod dial;
pub mod handshake;
pub mod netlink;
pub mod tcp_transport;
mod tun;

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use boringtun::noise::Tunn;
use boringtun::x25519::{PublicKey, StaticSecret};
use feilian_centralnat::{Adapter, Engine, OPTION_SIZE};
use ipnetwork::IpNetwork;
use tokio::net::UdpSocket;
use tokio::sync::watch;

pub use dial::Dialer;
pub use feilian_centralnat::{Config as CentralConfig, Mapping as CentralMapping, Stats as CentralStats};
use device::{Device, Outer, Peer};
use handshake::{LastHandshake, Sample};
use tun::Tun;

/// 与原客户端一致的持续保活间隔（秒）。
pub const PERSISTENT_KEEPALIVE: u16 = 10;

/// 外层 UDP socket 缓冲区。容器有 NET_ADMIN，用 SO_*BUFFORCE 越过 VM 的
/// `net.core.rmem_max`（212992），突发流量时不在内核丢包。
pub const UDP_SOCKET_BUFFER: usize = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Udp,
    Tcp,
}

pub struct Settings {
    /// TUN 接口名。
    pub name: String,
    pub v4: Ipv4Addr,
    pub v6: Option<Ipv6Addr>,
    /// 服务端下发的 MTU（线路 MTU）。
    pub wire_mtu: u16,
    pub private_key: [u8; 32],
    pub peer_key: [u8; 32],
    pub endpoint: SocketAddr,
    /// WireGuard AllowedIPs（含仅用于传输的 NatIP）。
    pub allowed_ips: Vec<IpNetwork>,
    /// SOCKS 可达的目标路由。
    pub routes: Vec<IpNetwork>,
    pub dns: Vec<IpAddr>,
    pub transport: Transport,
    pub central: CentralConfig,
}

/// TUN MTU：Central 选项占 8 字节，计入线路 MTU。
pub fn tun_mtu(wire_mtu: u16, central: bool, ipv6: bool) -> Result<u16> {
    if !central {
        return Ok(wire_mtu);
    }
    let mut mtu = wire_mtu.saturating_sub(OPTION_SIZE as u16);
    // 保留 IPv6 的最小 MTU；超出线路 MTU 的 IPv4 报文由适配层反馈 PMTU。
    if ipv6 && mtu < 1280 {
        if wire_mtu < 1280 {
            bail!("VPN MTU {wire_mtu} 不满足 IPv6 最小要求");
        }
        mtu = 1280;
    }
    if mtu < 576 {
        bail!("Central 扩展后的 IPv4 MTU {mtu} 太小");
    }
    Ok(mtu)
}

/// 外层 UDP socket，强制设置收发缓冲区。
async fn bind_udp(endpoint: SocketAddr) -> io::Result<UdpSocket> {
    let local: SocketAddr = if endpoint.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().expect("literal");
    let socket = UdpSocket::bind(local).await?;
    for (option, name) in [(libc::SO_RCVBUFFORCE, "接收"), (libc::SO_SNDBUFFORCE, "发送")] {
        if let Err(e) = set_int_option(&socket, libc::SOL_SOCKET, option, UDP_SOCKET_BUFFER as libc::c_int) {
            log::warn!("无法设置外层 UDP {name}缓冲区: {e}");
        }
    }
    Ok(socket)
}

pub(crate) fn set_int_option(fd: &impl std::os::fd::AsRawFd, level: libc::c_int, option: libc::c_int, value: libc::c_int) -> io::Result<()> {
    let rc = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            level,
            option,
            (&value as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub struct Tunnel {
    device: Device,
    failed: watch::Receiver<bool>,
    adapter: Arc<Adapter>,
    endpoint: SocketAddr,
    last_handshake: Mutex<LastHandshake>,
}

impl Tunnel {
    /// 创建 TUN、配置路由并启动 WireGuard。返回隧道与 SOCKS 出站拨号器。
    pub async fn start(s: Settings) -> Result<(Tunnel, Dialer)> {
        let engine = Engine::new(Some(s.v4), &s.central).context("Central 配置无效")?;
        let central = engine.enabled();
        let mtu = tun_mtu(s.wire_mtu, central, s.v6.is_some())?;
        let adapter = Arc::new(Adapter::new(engine, usize::from(s.wire_mtu)));
        let tun = Tun::open(&s.name).context("创建 TUN 设备（需要 NET_ADMIN 与 /dev/net/tun）")?;
        let plan = netlink::Plan {
            name: s.name.clone(),
            mtu: u32::from(mtu),
            v4: s.v4,
            v6: s.v6,
            routes: s.routes.clone(),
        };
        let v6 = netlink::configure(&plan).await.context("配置隧道接口与路由")?;
        let outer = match s.transport {
            Transport::Udp => Outer::Udp(Arc::new(bind_udp(s.endpoint).await.context("创建外层 UDP socket")?)),
            Transport::Tcp => Outer::tcp(s.endpoint),
        };
        // 本地会话索引的高 24 位；低 8 位由 boringtun 轮换。
        let index = rand::random::<u32>() >> 8;
        let tunn = Tunn::new(
            StaticSecret::from(s.private_key),
            PublicKey::from(s.peer_key),
            None,
            Some(PERSISTENT_KEEPALIVE),
            index,
            None,
        );
        let (failed_tx, failed) = watch::channel(false);
        let peer = Peer { endpoint: s.endpoint, allowed_ips: s.allowed_ips };
        let device = Device::start(tunn, tun, adapter.clone(), outer, peer, usize::from(mtu), failed_tx);
        log::info!(
            "隧道已启动：{} MTU {mtu}（线路 {}），外层 {:?} → {}，Central 映射{}",
            s.name,
            s.wire_mtu,
            s.transport,
            s.endpoint,
            if central { "已启用" } else { "未启用" }
        );
        let dialer = Dialer::new(s.v4, v6, &s.dns, s.routes).context("初始化隧道内 DNS")?;
        let tunnel = Tunnel {
            device,
            failed,
            adapter,
            endpoint: s.endpoint,
            last_handshake: Mutex::new(LastHandshake::default()),
        };
        Ok((tunnel, dialer))
    }

    /// 当前 peer 状态（握手间隔、网关地址、收发字节）。
    pub async fn sample(&self) -> Sample {
        let (since, tx_bytes, rx_bytes) = self.device.stats();
        let since = self.last_handshake.lock().unwrap().update(Instant::now(), since);
        Sample { since_handshake: since, endpoint: Some(self.endpoint), rx_bytes, tx_bytes }
    }

    pub fn central_stats(&self) -> CentralStats {
        self.adapter.engine().stats()
    }

    /// 等待不可恢复的设备错误（例如 TUN 读写失败、外层 socket 出错）。
    pub async fn failed(&self) {
        let mut failed = self.failed.clone();
        let _ = failed.wait_for(|f| *f).await;
    }

    /// 结束数据循环并关闭 TUN 与外层连接。
    pub async fn stop(self) {
        self.device.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tun_mtu_reserves_the_central_option() {
        assert_eq!(tun_mtu(1400, true, false).unwrap(), 1392);
        assert_eq!(tun_mtu(1400, false, false).unwrap(), 1400);
        // IPv6 最小 MTU 优先，超出部分由 PMTU 反馈处理。
        assert_eq!(tun_mtu(1284, true, true).unwrap(), 1280);
        assert!(tun_mtu(1200, true, true).is_err());
        assert!(tun_mtu(580, true, false).is_err());
    }
}
