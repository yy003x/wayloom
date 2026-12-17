use anyhow::{Context, Result, ensure};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub fn fetch_subscription(url: &str) -> Result<String> {
    ensure!(super::valid_url(url), "订阅需要有效的 HTTPS 地址");
    #[cfg(windows)]
    let curl = PathBuf::from(std::env::var_os("SystemRoot").context("缺少 SystemRoot")?)
        .join("System32/curl.exe");
    #[cfg(not(windows))]
    let curl = PathBuf::from("/usr/bin/curl");
    // 私有订阅地址只经过标准输入。包括重定向在内的下载均限制为 HTTPS。
    let mut child = Command::new(curl)
        .args([
            "-q",
            "--globoff",
            "--silent",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "30",
            "--max-filesize",
            "4194304",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = writeln!(
        child.stdin.take().context("缺少订阅下载输入")?,
        "url = \"{url}\""
    );
    let mut data = Vec::new();
    let received = child
        .stdout
        .take()
        .context("缺少订阅下载输出")?
        .take(4194305)
        .read_to_end(&mut data);
    let status = child.wait()?;
    ensure!(
        status.success() && data.len() <= 4194304,
        "订阅下载失败或超过 4 MiB"
    );
    sent?;
    received?;
    Ok(String::from_utf8(data)?)
}
