use super::{ProbeChild, TIMEOUT, Transfer, dial_address, head_requests_with_auth, measure};
use crate::speedtest::kernel;
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddrV4},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

fn start_probe(mut config: Value, tag: &str, password: &str) -> Result<(ProbeChild, SocketAddrV4)> {
    // 让内核自己绑定随机端口，避免先探测端口再释放造成地址竞争。
    config["inbounds"] = json!([{
        "type": "socks", "tag": "probe", "listen": "127.0.0.1", "listen_port": 0,
        "users": [{"username": "wayloom", "password": password}]
    }]);
    config["route"]["final"] = json!(tag);
    config["route"]["rules"] = json!([]);
    config["log"] = json!({"level":"info", "output":"stderr"});

    let mut child = ProbeChild(
        Command::new(kernel()?)
            .args(["run", "--disable-color", "-c", "stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let input = child.0.stdin.take().context("缺少内核配置输入")?;
    serde_json::to_writer(input, &config)?;
    let log = child.0.stderr.take().context("缺少内核启动日志")?;
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut ready = Some(send);
        for line in BufReader::new(log).lines().map_while(Result::ok) {
            if let Some((_, address)) = line.split_once("tcp server started at ")
                && let Some(notify) = ready.take()
            {
                let _ = notify.send(address.trim().parse::<SocketAddrV4>());
            }
        }
    });
    let addr = receive
        .recv_timeout(TIMEOUT)
        .context("测速内核未报告监听地址")??;
    ensure!(
        *addr.ip() == Ipv4Addr::LOCALHOST && addr.port() != 0,
        "测速入口地址无效"
    );
    Ok((child, addr))
}

pub(super) fn via_outbound(config: Value, tag: &str, url: &str) -> Result<Transfer> {
    dial_address(url)?;
    // Windows 上 tools connect 的标准流未能完成双向转发；使用同一内核的本机 SOCKS 入口。
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|e| anyhow!("生成测速凭据失败：{e}"))?;
    let password = format!("{:032x}", u128::from_le_bytes(random));
    let (_kernel, addr) = start_probe(config, tag, &password)?;
    let mut curl = head_requests_with_auth(url, Some(&format!("wayloom:{password}")))?;
    curl.args(["--noproxy", "", "--proxy", &format!("socks5h://{addr}")]);
    measure(curl, |_| Ok(())).with_context(|| format!("出口 {tag} 延迟测试失败"))
}
