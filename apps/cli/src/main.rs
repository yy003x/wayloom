use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, Write, stdin};
use std::process::{Command, Stdio};
use wayloom_backend::imports::{ImportRequest, Template, template_draft, valid_url};
use wayloom_backend::{Controller, NetworkSwitch};
fn read_input(limit: u64) -> Result<String> {
    let mut s = String::new();
    stdin().take(limit + 1).read_to_string(&mut s)?;
    ensure!(s.len() as u64 <= limit, "配置输入超过大小限制");
    Ok(s)
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

fn subscription(url: &str) -> Result<String> {
    ensure!(valid_url(url), "订阅需要有效的 HTTPS 地址");
    // 通过标准输入传递私有订阅地址，下载成功后才交给与本地文件相同的校验和应用流程。
    let mut child = Command::new("/usr/bin/curl")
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
    writeln!(child.stdin.take().unwrap(), "url = \"{url}\"")?;
    let mut data = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .take(4194305)
        .read_to_end(&mut data)?;
    let ok = child.wait()?.success();
    ensure!(data.len() <= 4194304 && ok, "订阅下载失败或超过 4 MiB");
    Ok(String::from_utf8(data)?)
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let cmd: Vec<_> = args.iter().map(String::as_str).collect();
    use wayloom_backend::{manager, service};
    match cmd.as_slice() {
        ["--version"] => {
            println!("wayloom {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        ["migrate-corplink-storage"] => return wayloom_backend::migrate_corplink(),
        ["service-dns", "restore"] => return wayloom_backend::dns::restore_legacy(),
        ["service-manager"] => return manager::serve(),
        ["service-manager-ready"] => return manager::ready(),
        ["sing-box", "helper-status"] => {
            println!("{}", manager::setup_status()?);
            return Ok(());
        }
        ["sing-box", "helper-status", "--for-build", build] => {
            println!(
                "{}",
                serde_json::to_string(&manager::helper_status(Some(build))?)?
            );
            return Ok(());
        }
        ["sing-box", "install-helper"] => {
            manager::install()?;
            println!("专用后台服务已就绪");
            return Ok(());
        }
        ["sing-box", "uninstall-helper"] => {
            manager::uninstall()?;
            println!("专用后台服务已卸载");
            return Ok(());
        }
        ["service-run", kernel, config] => return service::run(kernel.as_ref(), config.as_ref()),
        ["service-mixed-run", kernel, config, cache] => {
            return service::run_mixed(kernel.as_ref(), config.as_ref(), cache.as_ref());
        }
        ["service-log"] => return service::collect_log(&mut stdin().lock(), ".".as_ref()),
        ["service-log", config] => return service::collect_configured_log(config.as_ref()),
        ["service-api", config] => return service::serve_tun_api(config.as_ref()),
        ["service-ready", job, config] => return service::ready(job, config.as_ref()),
        ["service-check-routes", family @ ("ipv4" | "dual")] => {
            return service::check_route_coverage(*family == "dual");
        }
        _ => {}
    }
    let c = Controller::open()?;
    match cmd.as_slice() {
        ["migrate-mixed-launcher"] => {
            c.action("migrate-mixed-launcher", None)?;
        }
        ["service-change"] => println!(
            "{}",
            c.run_change(serde_json::from_reader(stdin().lock())?)?
        ),
        ["status", "--json"] => println!("{}", c.status()?),
        ["status"] => {
            let s = c.status()?;
            println!(
                "sing-box：{}，TUN：{}，系统代理：{}，mixed 端口：{}",
                s["state"].as_str().unwrap_or("?"),
                s["tun"],
                s["system_proxy"],
                s["mixed_port"]
            );
            if let Some(error) = s["system_proxy_error"].as_str() {
                println!("macOS 系统代理状态不可用（{error}）");
            }
            for key in ["cleanup_detail", "tun_error"] {
                if let Some(detail) = s[key].as_str() {
                    println!("{detail}");
                }
            }
            if s["tun"] == true {
                match wayloom_backend::dns::panel() {
                    Ok((name, servers)) => println!(
                        "网络服务 {name} 的 DNS：{}",
                        if servers.is_empty() {
                            "自动".into()
                        } else {
                            servers.join(", ")
                        }
                    ),
                    Err(e) => println!("物理网卡 DNS 不可用（{e:#}）"),
                }
                println!("代理上游 DNS：{}", s["dns_upstream"]);
            }
        }
        [op @ ("panel-start" | "panel-tun-on" | "panel-sync-helper")] => {
            println!("{}", c.action(op, None)?)
        }
        ["sing-box", "start", "--tun"] => println!("{}", c.start_with_tun()?),
        ["sing-box", op @ ("start" | "stop" | "apply")] => println!("{}", c.action(op, None)?),
        ["sing-box", "validate"] => {
            c.validate(&read_input(16 << 20)?)?;
            println!("配置校验通过");
        }
        ["sing-box", "update"] => println!("{}", c.action("apply", Some(&read_input(16 << 20)?))?),
        ["sing-box", "import-file"] => println!(
            "{}",
            c.apply_import(ImportRequest {
                data: read_input(4 << 20)?,
                url: None,
                base: None,
                refresh: false,
                source_id: None,
                credentials: Default::default(),
                keep_local: None,
                template: Template::Original
            })?
        ),
        ["sing-box", "import-url"] => {
            let url = read_input(16 * 1024)?.trim().to_owned();
            let req = ImportRequest {
                data: subscription(&url)?,
                url: Some(url),
                refresh: false,
                source_id: None,
                credentials: Default::default(),
                keep_local: None,
                base: None,
                template: Template::Original,
            };
            println!("{}", c.apply_import(req)?);
        }
        ["subscription-fetch"] => {
            let input = read_input(16 * 1024)?;
            let url = if input.trim().is_empty() {
                c.subscription_url(None, None)?
            } else {
                input.trim().to_owned()
            };
            print!("{}", subscription(&url)?);
        }
        ["subscription-fetch", "--refresh", id] => {
            print!("{}", subscription(&c.subscription_url(Some(id), None)?)?);
        }
        ["subscription-fetch", "--refresh", id, "--url-stdin"] => {
            let supplied = read_input(16 * 1024)?;
            print!(
                "{}",
                subscription(&c.subscription_url(Some(id), Some(supplied.trim()))?)?
            );
        }
        [op @ ("import-preview" | "import-apply")] => {
            let req = serde_json::from_str(&read_input(26 << 20)?)?;
            if *op == "import-preview" {
                println!("{}", c.preview_import(&req)?);
            } else {
                println!("{}", c.apply_import(req)?);
            }
        }
        ["rules-template", policy] => {
            let mut p = serde_json::from_str(&read_input(5 << 20)?)?;
            template_draft(
                &mut p,
                match *policy {
                    "basic" => Template::Basic,
                    "china" => Template::China,
                    _ => bail!("未知模板"),
                },
            )?;
            println!("{}", serde_json::to_string(&p)?);
        }
        ["credential-account", tag] => println!(
            "{}",
            c.credential_accounts()?
                .get(*tag)
                .context("请先添加使用密码的节点")?
        ),
        ["panel-profile"] => println!("{}", serde_json::to_string(&c.profile_text()?)?),
        ["panel-state"] => println!("{}", c.panel_state()?),
        ["credential-save", tag, account] => {
            c.update_password(tag, account, Some(&read_input(4 << 20)?))?
        }
        ["credential-delete", tag, account] => c.update_password(tag, account, None)?,
        ["credential-accounts"] => {
            println!("{}", serde_json::to_string(&c.credential_accounts()?)?)
        }
        ["profile-path"] => println!("{}", c.profile_location().display()),
        ["use-profile-file", path] => ensure!(
            std::path::Path::new(path) == c.profile_location(),
            "个人配置固定保存在 {}，可用 make sing-box apply FILE=配置文件 导入",
            c.profile_location().display()
        ),
        ["panel-update"] => println!("{}", c.panel_update(&read_input(40 << 20)?)?),
        ["sing-box", "check"] => {
            c.check()?;
            println!("配置校验通过");
        }
        ["sing-box", "tun-check"] => {
            c.check_tun()?;
            println!("TUN 配置与公网路由冲突检查通过；尚未更改系统网络");
        }
        [
            "sing-box",
            op @ ("tun-on" | "tun-off" | "proxy-on" | "proxy-off"),
        ] => {
            let switch = if op.starts_with("tun-") {
                NetworkSwitch::Tun
            } else {
                NetworkSwitch::SystemProxy
            };
            println!("{}", c.set_network(switch, Some(op.ends_with("-on")))?);
        }
        ["sing-box", "logs"] => println!("{}", c.logs()?),
        ["profile"] | ["sing-box", "profile"] => {
            println!("{}", serde_json::to_string_pretty(&c.shareable_profile()?)?);
        }
        ["connections"] | ["sing-box", "connections"] => println!("{}", c.connections()?),
        ["exit-ip-selections"] => println!("{}", c.exit_ip_selections()?),
        ["exit-ip-trace", target, node, revision] => {
            c.exit_ip_trace(target, node, revision.parse()?)?
        }
        ["latency-test", tag] => println!("{}", c.latency_test(tag, None)?),
        ["latency-test", tag, "--url", url] => println!("{}", c.latency_test(tag, Some(url))?),
        ["website-latency", inlet] => {
            println!("{}", c.website_latency(inlet, &read_input(1 << 16)?)?)
        }
        ["speed-test", tag] => println!("{}", c.speed_test(tag, None)?),
        ["speed-test", tag, "--config-url", url] => println!("{}", c.speed_test(tag, Some(url))?),
        [] | ["help"] | ["--help"] => println!(
            "wayloom status [--json] | profile | connections | latency-test <节点|direct> [--url HTTP(S)地址] | speed-test <节点|direct> [--config-url HTTPS地址] | sing-box start|stop|check|validate|apply|logs|update|tun-check|tun-on|tun-off|proxy-on|proxy-off|install-helper|uninstall-helper"
        ),
        _ => bail!("不支持的参数；运行 wayloom help"),
    }
    Ok(())
}
