use super::service::{api_for_pid, ensure_peer};
use crate::config::SELECTOR_DNS;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

fn groups(cfg: &Value) -> impl Iterator<Item = &str> {
    cfg["dns"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|server| server["tag"].as_str()?.strip_prefix(SELECTOR_DNS))
}

pub(super) fn needed(cfg: &Value) -> bool {
    groups(cfg).next().is_some()
}

#[derive(Deserialize, Serialize)]
pub(super) struct Ports {
    groups: BTreeMap<String, u16>,
    uplink: u16,
    upstream: u16,
}

impl Ports {
    pub(super) fn configure(&self, cfg: &mut Value) -> Result<()> {
        let servers = cfg["dns"]["servers"]
            .as_array_mut()
            .context("缺少 DNS 服务器")?;
        for server in servers {
            let Some(tag) = server["tag"].as_str() else {
                continue;
            };
            if let Some(group) = tag.strip_prefix(SELECTOR_DNS) {
                let port = self.groups.get(group).context("缺少出口组 DNS 端口")?;
                *server = json!({"type":"tcp","tag":tag,"server":"127.0.0.1","server_port":port});
            }
        }
        let mut dns_rules = Vec::new();
        let mut inputs = Vec::new();
        for (server, port) in [("uplink", self.uplink), ("upstream", self.upstream)] {
            let inbound = format!("wayloom:dns:{server}");
            let secret = cfg["experimental"]["clash_api"]["secret"]
                .as_str()
                .context("缺少控制令牌")?
                .to_owned();
            cfg["inbounds"]
                .as_array_mut()
                .context("缺少入站配置")?
                .push(
                    json!({"type":"socks","tag":inbound,"listen":"127.0.0.1","listen_port":port,
                       "users":[{"username":"wayloom","password":secret}]}),
                );
            dns_rules.push(
                json!({"inbound":inbound,"action":"route","server":server,"disable_cache":true}),
            );
            inputs.push(inbound);
        }
        if let Some(rules) = cfg["dns"]["rules"].as_array_mut() {
            dns_rules.append(rules);
        }
        cfg["dns"]["rules"] = json!(dns_rules);
        cfg["route"]["rules"]
            .as_array_mut()
            .context("缺少路由规则")?
            .insert(0, json!({"inbound":inputs,"action":"hijack-dns"}));
        Ok(())
    }
}

struct Router {
    kernel_pid: u32,
    api_port: u16,
    secret: String,
    ports: Ports,
    nodes: HashSet<String>,
    clients: AtomicUsize,
}

impl Router {
    fn resolver(&self, port: u16) -> Result<TcpStream> {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        socket.set_read_timeout(Some(Duration::from_secs(6)))?;
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        socket.write_all(&[5, 1, 2])?;
        let mut reply = [0; 2];
        socket.read_exact(&mut reply)?;
        ensure!(reply == [5, 2], "内部 DNS 监听未要求认证");
        // 握手后核对内核已接受的套接字，再传递凭据和查询，不依赖普通账户查询其他进程。
        ensure_peer(self.kernel_pid, &socket)?;
        let mut auth = vec![1, 7];
        auth.extend_from_slice(b"wayloom");
        auth.push(self.secret.len().try_into()?);
        auth.extend_from_slice(self.secret.as_bytes());
        socket.write_all(&auth)?;
        socket.read_exact(&mut reply)?;
        ensure!(reply == [1, 0], "内部 DNS 认证失败");
        socket.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, 0, 53])?;
        let mut header = [0; 4];
        socket.read_exact(&mut header)?;
        ensure!(header[..3] == [5, 0, 0], "内部 DNS 连接失败");
        let length = match header[3] {
            1 => 4,
            4 => 16,
            3 => {
                let mut len = [0];
                socket.read_exact(&mut len)?;
                usize::from(len[0])
            }
            _ => bail!("内部 DNS 监听返回无效地址类型"),
        };
        socket.read_exact(&mut vec![0; length + 2])?;
        Ok(socket)
    }

    fn serve(&self, mut client: TcpStream, group: &str) -> Result<()> {
        client.set_read_timeout(Some(Duration::from_secs(15)))?;
        client.set_write_timeout(Some(Duration::from_secs(3)))?;
        ensure_peer(self.kernel_pid, &client)?;
        loop {
            let mut size = [0; 2];
            if let Err(e) = client.read_exact(&mut size) {
                if matches!(
                    e.kind(),
                    ErrorKind::UnexpectedEof | ErrorKind::TimedOut | ErrorKind::WouldBlock
                ) {
                    return Ok(());
                }
                return Err(e.into());
            }
            let mut query = vec![0; u16::from_be_bytes(size) as usize];
            ensure!(query.len() >= 12, "无效的 DNS 消息长度");
            client.read_exact(&mut query)?;
            // 一个查询读取一份活动组快照，包括 selected 指向另一组的情况。
            let state = api_for_pid(self.kernel_pid, self.api_port, &self.secret, "group")?;
            let groups = state["proxies"].as_array().context("控制端未返回出口组")?;
            let mut current = group;
            let mut seen = HashSet::new();
            while !self.nodes.contains(current) {
                ensure!(seen.insert(current), "出口组选择形成循环");
                current = groups
                    .iter()
                    .find(|g| g["name"] == current)
                    .and_then(|g| g["now"].as_str())
                    .filter(|s| !s.is_empty())
                    .with_context(|| format!("缺少出口组 {current} 的运行时选择"))?;
            }
            let port = if current == "direct" {
                self.ports.uplink
            } else {
                self.ports.upstream
            };
            let mut resolver = self.resolver(port)?;
            resolver.write_all(&size)?;
            resolver.write_all(&query)?;
            resolver.read_exact(&mut size)?;
            let mut response = vec![0; u16::from_be_bytes(size) as usize];
            resolver.read_exact(&mut response)?;
            ensure!(
                response.len() >= 12 && response[..2] == query[..2],
                "DNS 响应与查询不匹配"
            );
            client.write_all(&size)?;
            client.write_all(&response)?;
        }
    }
}

pub(super) fn start(cfg: &Value) -> Result<()> {
    let api = &cfg["experimental"]["clash_api"];
    let api_port = api["external_controller"]
        .as_str()
        .and_then(|s| s.strip_prefix("127.0.0.1:"))
        .context("缺少本机控制端口")?
        .parse()?;
    let mut reserved: HashSet<u16> = cfg["inbounds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| i["listen_port"].as_u64()?.try_into().ok())
        .collect();
    reserved.insert(api_port);
    let bind = || -> Result<TcpListener> {
        for _ in 0..32 {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            if !reserved.contains(&listener.local_addr()?.port()) {
                return Ok(listener);
            }
        }
        bail!("无法分配内部 DNS 端口")
    };
    let uplink = bind()?;
    let upstream = bind()?;
    let mut listeners = Vec::new();
    let mut ports = Ports {
        groups: BTreeMap::new(),
        uplink: uplink.local_addr()?.port(),
        upstream: upstream.local_addr()?.port(),
    };
    for group in groups(cfg) {
        let listener = bind()?;
        ports
            .groups
            .insert(group.into(), listener.local_addr()?.port());
        listeners.push((group.to_owned(), listener));
    }
    let router = Arc::new(Router {
        kernel_pid: unsafe { libc::getppid() } as u32,
        api_port,
        secret: api["secret"].as_str().context("缺少控制令牌")?.to_owned(),
        ports,
        nodes: cfg["outbounds"]
            .as_array()
            .context("缺少出口配置")?
            .iter()
            .filter(|out| out["type"] != "selector" && out["type"] != "urltest")
            .filter_map(|out| out["tag"].as_str().map(str::to_owned))
            .collect(),
        clients: AtomicUsize::new(0),
    });
    for (group, listener) in listeners {
        let router = Arc::clone(&router);
        thread::Builder::new().spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { break };
                if router.clients.fetch_add(1, Ordering::Relaxed) >= 32 {
                    router.clients.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let shared = Arc::clone(&router);
                let group = group.clone();
                if thread::Builder::new()
                    .spawn(move || {
                        if let Err(e) = shared.serve(client, &group) {
                            eprintln!("出口组 DNS：{e:#}");
                        }
                        shared.clients.fetch_sub(1, Ordering::Relaxed);
                    })
                    .is_err()
                {
                    router.clients.fetch_sub(1, Ordering::Relaxed);
                }
            }
        })?;
    }
    drop((uplink, upstream));
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, &router.ports)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
