use super::{ProbeChild, Transfer, dial_address, head_requests, measure};
use crate::speedtest::kernel;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, ErrorKind},
    net::{Shutdown, TcpListener},
    os::windows::io::FromRawHandle,
    process::{Command, Stdio},
    ptr,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND},
    System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_NOWAIT,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_WAIT, SetNamedPipeHandleState,
    },
};

fn connect_outbound(config: &Value, tag: &str, address: &str, log: &File) -> Result<ProbeChild> {
    // 内核的标准输入输出传输 TCP 数据，配置只通过本机一次性管道交给刚启动的子进程。
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        r"\\.\pipe\Wayloom.Probe.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let path: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let handle = unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            0,
            0,
            ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    let mut pipe = unsafe { File::from_raw_handle(handle) };
    let mut child = ProbeChild(
        Command::new(kernel()?)
            .args([
                "tools",
                "connect",
                "--disable-color",
                "-c",
                &name,
                "--outbound",
                tag,
                "--",
                address,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log.try_clone()?)
            .spawn()?,
    );
    let deadline = Instant::now() + super::TIMEOUT;
    loop {
        if unsafe { ConnectNamedPipe(handle, ptr::null_mut()) } != 0 {
            // 非阻塞管道首次成功只表示开始监听，须等到客户端确实接通。
            continue;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING) => {
                ensure!(
                    child.0.try_wait()?.is_none() && Instant::now() < deadline,
                    "内核未读取测速配置"
                );
                thread::sleep(Duration::from_millis(10));
            }
            _ => return Err(error.into()),
        }
    }
    let mut pid = 0;
    if unsafe { GetNamedPipeClientProcessId(handle, &mut pid) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(pid == child.0.id(), "测速配置接收进程不匹配");
    if unsafe { SetNamedPipeHandleState(handle, &PIPE_WAIT, ptr::null(), ptr::null()) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    serde_json::to_writer(&mut pipe, config)?;
    pipe.sync_all()?;
    Ok(child)
}

pub(super) fn via_outbound(config: Value, tag: &str, url: &str) -> Result<Transfer> {
    let address = dial_address(url)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let mut curl = head_requests(url)?;
    curl.args([
        "--noproxy",
        "*",
        "--connect-to",
        &format!("::127.0.0.1:{}", listener.local_addr()?.port()),
    ]);
    let mut listener = Some(listener);
    let mut dialer = None;
    measure(curl, |log| {
        if let Some(waiting) = &listener {
            match waiting.accept() {
                Ok((mut stream, _)) => {
                    listener = None;
                    stream.set_nonblocking(false)?;
                    let mut child = connect_outbound(&config, tag, &address, log)?;
                    let mut send = child.0.stdin.take().context("缺少内核输入")?;
                    let mut receive = child.0.stdout.take().context("缺少内核输出")?;
                    let mut inbound = stream.try_clone()?;
                    thread::spawn(move || io::copy(&mut inbound, &mut send));
                    thread::spawn(move || {
                        let _ = io::copy(&mut receive, &mut stream);
                        let _ = stream.shutdown(Shutdown::Write);
                    });
                    dialer = Some(child);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })
    .with_context(|| format!("出口 {tag} 延迟测试失败"))
}
