use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, stdin};
use wayloom_backend::imports::{
    ImportRequest, Template, fetch_subscription as subscription, template_draft,
};
use wayloom_backend::{Controller, NetworkSwitch};
fn read_input(limit: u64) -> Result<String> {
    let mut s = String::new();
    stdin().take(limit + 1).read_to_string(&mut s)?;
    ensure!(s.len() as u64 <= limit, "配置输入超过大小限制");
    Ok(s)
}
fn main() {
    if let Err(e) = run() {
        desktop::report(&e);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let cmd: Vec<_> = args.iter().map(String::as_str).collect();
    use wayloom_backend::{manager, service};
    match cmd.as_slice() {
        ["desktop", action] => return desktop::run(action),
        ["--version"] => {
            println!("wayloom {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        ["validate-latency-url"] => {
            return wayloom_backend::validate_latency_url(&read_input(16 << 10)?);
        }
        ["service-manager"] => return manager::serve(),
        ["bundled-service", role] => return manager::run_bundled(role),
        ["service-migrate-legacy"] => return manager::migrate_legacy(),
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
        ["service-mixed-run", kernel, config, work] => {
            return service::run_mixed(kernel.as_ref(), config.as_ref(), work.as_ref());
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
        ["init-storage"] => (),
        ["sync-company-probe"] => c.sync_corplink_runtime()?,
        ["company-probe-url"] => println!("{}", serde_json::to_string(&c.company_probe_url()?)?),
        ["service-change"] => println!(
            "{}",
            c.run_change(serde_json::from_reader(stdin().lock())?)?
        ),
        ["service-change", "--progress"] => {
            use std::io::{Write, stdout};
            let change = serde_json::from_reader(stdin().lock())?;
            let result = c
                .with_tun_release_observer(|| {
                    // 窗口退出只会丢失进度通知，后台仍须完成端口交接或回滚。
                    let _ = writeln!(
                        stdout().lock(),
                        "{}",
                        serde_json::json!({"phase":"restoring-proxy"})
                    );
                })
                .run_change(change)?;
            writeln!(
                stdout().lock(),
                "{}",
                serde_json::json!({"done":true,"result":result})
            )?;
        }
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
        ["sing-box", op @ ("import-file" | "import-url"), flags @ ..]
            if flags.is_empty() || flags == ["--original"] =>
        {
            let (data, url) = if *op == "import-url" {
                let url = read_input(16 * 1024)?.trim().to_owned();
                (subscription(&url)?, Some(url))
            } else {
                (read_input(4 << 20)?, None)
            };
            let profile = c.profile()?;
            let template = if flags.is_empty()
                && profile.service_groups.is_some()
                && profile.has_service_rules()
            {
                Template::Services
            } else {
                Template::Original
            };
            println!(
                "{}",
                c.apply_import(ImportRequest {
                    data,
                    url,
                    template,
                    ..Default::default()
                })?
            );
        }
        ["subscription-status"] => println!("{}", c.subscription_status()?),
        ["subscription-fetch"] => {
            let input = read_input(16 * 1024)?;
            let url = if input.trim().is_empty() {
                c.subscription_url(None)?
            } else {
                input.trim().to_owned()
            };
            print!("{}", subscription(&url)?);
        }
        ["subscription-fetch", "--refresh", id] => {
            print!("{}", subscription(&c.subscription_url(Some(id))?)?);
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
                    "services" => Template::Services,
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
        ["panel-state"] => println!("{}", c.panel_state()?),
        ["panel-exit-test"] => {
            let test = serde_json::from_str(&read_input(1 << 20)?)?;
            println!("{}", serde_json::to_string(&c.panel_exit_test(test)?)?);
        }
        ["credential-save", tag, account] => {
            c.update_password(tag, account, Some(&read_input(4 << 20)?))?
        }
        ["credential-delete", tag, account] => c.update_password(tag, account, None)?,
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
        ["automatic-selections"] => {
            println!("{}", serde_json::to_string(&c.automatic_selections()?)?)
        }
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
