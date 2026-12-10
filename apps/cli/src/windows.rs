use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    fs::OpenOptions,
    io::{self, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use wayloom_backend::{Controller, imports::ImportRequest};
use windows_sys::Win32::System::{
    Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent},
    Threading::CREATE_NEW_PROCESS_GROUP,
};

fn host(runtime: &Path) -> Result<()> {
    let base = env::current_exe()?
        .parent()
        .context("缺少程序目录")?
        .to_path_buf();
    let work = runtime.parent().context("缺少运行目录")?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(work.join("sing-box.log"))?;
    let mut kernel = Command::new(base.join("sing-box.exe"))
        .args(["run", "-c"])
        .arg(runtime)
        .current_dir(work)
        .creation_flags(CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    // 托盘退出、崩溃或会话结束时输入管道关闭，先给内核释放虚拟网卡的机会。
    let (closed, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        let _ = closed.send(());
    });
    loop {
        if let Some(status) = kernel.try_wait()? {
            ensure!(
                status.success(),
                "sing-box 异常退出 {status}，请查看运行日志"
            );
            return Ok(());
        }
        if rx.recv_timeout(Duration::from_millis(150)).is_ok() {
            break;
        }
    }
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, kernel.id()) } != 0;
    let until = Instant::now() + Duration::from_secs(5);
    while sent && Instant::now() < until {
        if kernel.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    kernel.kill()?;
    kernel.wait()?;
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if let ["host", runtime] = args.as_slice() {
        return host(Path::new(runtime));
    }
    if args == ["--version"] {
        println!("Wayloom {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut input = String::new();
    io::stdin()
        .take(8 * 1024 * 1024 + 1)
        .read_to_string(&mut input)?;
    ensure!(input.len() <= 8 * 1024 * 1024, "输入过大");
    match args.as_slice() {
        ["render", profile, target, ipv6, loopback] => Controller {
            profile_path: PathBuf::from(profile),
        }
        .render_to(
            Path::new(target),
            input.trim().to_owned(),
            ipv6.parse()?,
            loopback,
        ),
        ["import", profile, target] => {
            let req: ImportRequest = serde_json::from_str(&input)?;
            Controller {
                profile_path: PathBuf::from(profile),
            }
            .import_to(&req, Path::new(target))
        }
        _ => bail!(
            "用法：wayloom --version | render PROFILE RUNTIME IPV6 LOOPBACK | import PROFILE CANDIDATE | host RUNTIME"
        ),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}
