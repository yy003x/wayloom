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
    let work =
        wayloom_backend::layout::open(&wayloom_backend::layout::home()?)?.join("run/sing-box");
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
    if let ["desktop", action] = args.as_slice() {
        return desktop::run(action);
    }
    if args == ["init-storage"] {
        Controller::open()?;
        return Ok(());
    }
    if args == ["init-system-rules"] {
        return Controller::open()?.initialize_system_files();
    }
    if args == ["sync-company-probe"] {
        let ctl = Controller::open()?;
        ctl.sync_company_probe()?;
        print!("{}", serde_json::to_string(&ctl.company_probe_url()?)?);
        return Ok(());
    }
    if args == ["complete-profile"] {
        print!("{}", Controller::open()?.profile_text()?);
        return Ok(());
    }
    if args == ["profile-files"] {
        print!("{}", Controller::open()?.profile_files_json()?);
        return Ok(());
    }
    if args == ["proxy-sequence"] {
        use std::io::{BufRead, Write};
        let mut input = io::stdin().lock();
        let mut snapshot = String::new();
        input.read_line(&mut snapshot)?;
        let profile = serde_json::from_str(&snapshot)?;
        let targets = wayloom_backend::proxy::activation_checks(&profile);
        return wayloom_backend::proxy::start(Duration::from_secs(40), |step| {
            let request = if matches!(step, wayloom_backend::proxy::Step::Activate) {
                serde_json::json!({"step":step,"checks":targets,"dns_upstream":profile.dns_upstream()})
            } else {
                serde_json::json!({"step":step})
            };
            println!("{request}");
            io::stdout().flush()?;
            let mut line = String::new();
            ensure!(
                input.read_line(&mut line)? > 0,
                "Windows 会话控制进程已关闭"
            );
            let reply: serde_json::Value = serde_json::from_str(&line)?;
            if let Some(error) = reply["error"].as_str() {
                bail!("{error}");
            }
            Ok(reply["result"].clone())
        });
    }
    match args.as_slice() {
        ["corp-rules-init"] => {
            println!("{}", Controller::open()?.initialize_corp_document()?);
            return Ok(());
        }
        ["status"] | ["status", "--json"] => return desktop::run("status"),
        ["sing-box", action @ ("start" | "stop" | "logs")] => return desktop::run(action),
        ["profile-path"] => {
            println!("{}", Controller::open()?.profile_location().display());
            return Ok(());
        }
        ["profile"] | ["sing-box", "profile"] => {
            println!(
                "{}",
                serde_json::to_string_pretty(&Controller::open()?.shareable_profile()?)?
            );
            return Ok(());
        }
        ["connections"] => return desktop::run("connections"),
        _ => {}
    }
    if let ["host", runtime] = args.as_slice() {
        return host(Path::new(runtime));
    }
    if args == ["--version"] {
        println!("Wayloom {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut input = String::new();
    io::stdin()
        .take((42 << 20) + 1)
        .read_to_string(&mut input)?;
    ensure!(input.len() <= 42 << 20, "输入过大");
    match args.as_slice() {
        ["persist-profile"] => Controller::open()?.persist_complete_profile(&input),
        ["commit-profile-files"] => {
            print!("{}", Controller::open()?.commit_profile_files(&input)?);
            Ok(())
        }
        ["restore-profile-files"] => Controller::open()?.restore_profile_files(&input),
        ["corp-rules-prepare", profile, dir] => {
            let controller = Controller { profile_path: PathBuf::from(profile) };
            let previous = controller.prepare_corp_files(&input, Path::new(dir))?;
            print!("{}", serde_json::to_string(&previous)?);
            Ok(())
        }
        ["replace-corp-file"] => Controller::open()?.replace_corp_file(&input),
        [
            op @ ("render" | "render-context" | "render-session"),
            profile,
            target,
            ipv6,
            loopback,
            extra @ ..,
        ] if extra.len() <= 1 => {
            let (active, key) = Controller {
                profile_path: PathBuf::from(profile),
            }
            .render_to(
                Path::new(target),
                input.trim().to_owned(),
                ipv6.parse()?,
                loopback,
                &extra
                    .first()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| Path::new(profile).with_file_name("corplink-rules.json")),
            )?;
            if *op == "render-context" {
                println!("{}", serde_json::to_string(&active)?);
            } else if *op == "render-session" {
                println!("{}", serde_json::json!({"profile":active, "key":key, "dns":active.dns_upstream()}));
            }
            Ok(())
        }
        ["edit" | "credential" | "restore-import", profile, target] => Controller {
            profile_path: PathBuf::from(profile),
        }
        .write_edit_candidate(args[0], &input, Path::new(target)),
        [op @ ("import" | "import-draft"), profile, target] => {
            let req: ImportRequest = serde_json::from_str(&input)?;
            let controller = Controller {
                profile_path: PathBuf::from(profile),
            };
            if *op == "import-draft" {
                controller.import_draft_to(&req, Path::new(target))
            } else {
                controller.import_to(&req, Path::new(target))
            }
        }
        _ => bail!(
            "用法：wayloom --version | render PROFILE RUNTIME IPV6 LOOPBACK | import PROFILE CANDIDATE | host RUNTIME"
        ),
    }
}

fn main() {
    if let Err(e) = run() {
        desktop::report(&e);
        std::process::exit(1);
    }
}
