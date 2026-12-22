#![cfg(target_os = "macos")]

use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn custom_company_directory_and_recovery_do_not_depend_on_opening_the_corp_page() -> Result<()> {
    let home = tempfile::tempdir()?;
    let root = home.path().join(".wayloom");
    let data = home.path().join("custom-data");
    fs::create_dir_all(&data)?;
    let run = |args: &[&str]| -> Result<Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_wayloom"))
            .env("HOME", home.path())
            .env("CORPLINK_DATA_DIR", &data)
            .args(args)
            .output()?;
        ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    fs::write(data.join("config.json"), br#"{"company_name":"A"}"#)?;
    let doc = run(&["desktop", "corp-rules-read"])?;
    assert_eq!(doc["company"], "A");
    let rules = json!({"domain_suffix":["shared.test"],"ip_cidr":[],
                       "tun_checks":{"company_url":"https://a.test/"}});
    fs::write(root.join("config/corplink-rules.json"), rules.to_string())?;
    fs::write(root.join("corplink/data/config.json"), br#"{"company_name":"ignored"}"#)?;
    fs::write(data.join("config.json"), br#"{"company_name":"B"}"#)?;
    let b = run(&["desktop", "profile"])?;
    assert!(b["tun_checks"]["company_url"].is_null());
    assert!(b["probe_error"].is_null());
    assert_eq!(run(&["desktop", "corp-rules-read"])?["company"], "B");
    fs::write(data.join("config.json"), br#"{"company_name":"A"}"#)?;
    assert_eq!(run(&["company-probe-url"])?, "https://a.test/");
    fs::write(root.join("corplink/state/company-probes.json"), "[broken")?;
    let local = run(&["desktop", "profile"])?;
    assert!(local["revision"].is_string() && local["probe_error"].is_string());
    assert!(local["tun_checks"]["company_url"].is_null());
    Ok(())
}
