use anyhow::{Context, Result, ensure};
use std::io::{self, Read};
use wayloom_backend::{Controller, imports::ImportRequest};

pub(super) fn report(error: &anyhow::Error) {
    let internal = std::env::args().nth(1).is_some_and(|a| {
        matches!(
            a.as_str(),
            "desktop" | "service-change" | "import" | "edit" | "credential"
        )
    });
    if internal {
        eprintln!(
            "{}",
            serde_json::json!(wayloom_backend::desktop::Failure::from_error(error))
        );
    } else {
        eprintln!("{error:#}");
    }
}

pub(super) fn run(action: &str) -> Result<()> {
    // 代理配置锁可能正在等待管理员授权，飞连的紧急停止只需自己的运行环境。
    #[cfg(not(windows))]
    if action == "corp-force-stop" {
        println!(
            "{}",
            serde_json::to_string(&Controller::force_stop_corplink()?)?
        );
        return Ok(());
    }
    #[cfg(not(windows))]
    if action == "close-tun-stream" {
        return wayloom_backend::Change::stream_tun_close();
    }
    if action == "about" {
        println!(
            "{}",
            serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"platform":std::env::consts::OS})
        );
        return Ok(());
    }
    if action == "poll-status" {
        // null 只表示本轮配置锁忙。手动查询继续等待完整的生效状态。
        #[cfg(not(windows))]
        let status = Controller::poll_status()?;
        #[cfg(windows)]
        let status = Controller::open()?.status()?;
        println!("{}", serde_json::to_string(&status)?);
        return Ok(());
    }
    let controller = Controller::open()?;
    if matches!(
        action,
        "profile" | "status" | "start" | "stop" | "restart" | "logs" | "connections"
    ) {
        println!(
            "{}",
            controller.desktop_action(action, serde_json::Value::Null)?
        );
        return Ok(());
    }
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take((42 << 20) + 1)
        .read_to_end(&mut input)?;
    ensure!(input.len() <= 42 << 20, "桌面请求过大");
    match action {
        "speed-stream" => {
            use std::io::Write;
            let data: serde_json::Value = serde_json::from_slice(&input)?;
            let revision = data["revision"].clone();
            let mut out = io::BufWriter::new(io::stdout().lock());
            let result =
                controller.group_test(serde_json::from_value(data)?, |completed, total| {
                    writeln!(
                        out,
                        "{}",
                        serde_json::json!({"revision":revision,"completed":completed,"total":total})
                    )?;
                    out.flush()?;
                    Ok(())
                })?;
            writeln!(out, "{}", serde_json::json!({"done":true,"result":result}))?;
            out.flush()?;
        }
        "fetch-subscription" => {
            let source: serde_json::Value = serde_json::from_slice(&input)?;
            let url = if let Some(id) = source["source_id"].as_str() {
                controller.subscription_url(Some(id))?
            } else {
                source["url"].as_str().context("缺少订阅地址")?.to_owned()
            };
            print!("{}", wayloom_backend::imports::fetch_subscription(&url)?);
        }
        "preview-import" => println!(
            "{}",
            controller.preview_import(&serde_json::from_slice(&input)?)?
        ),
        "apply-import" => {
            let request: ImportRequest = serde_json::from_slice(&input)?;
            ensure!(request.base.is_some(), "请先预览再应用");
            println!("{}", controller.apply_import(request)?);
        }
        _ => println!(
            "{}",
            controller.desktop_action(
                action,
                if input.is_empty() {
                    serde_json::Value::Null
                } else {
                    serde_json::from_slice(&input)?
                }
            )?
        ),
    }
    Ok(())
}
