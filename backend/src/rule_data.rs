use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn definition(tag: &str, cache_root: Option<&Path>) -> Result<Value> {
    let contents: &[u8] = match tag {
        "geosite-builtin-cn" => include_bytes!("../../config/sing-box/rules/geosite-cn.srs"),
        "geoip-builtin-cn" => include_bytes!("../../config/sing-box/rules/geoip-cn.srs"),
        _ => {
            let family = if tag.starts_with("geosite-") {
                "geosite"
            } else {
                "geoip"
            };
            return Ok(
                json!({"type":"remote","tag":tag,"format":"binary","url":format!("https://raw.githubusercontent.com/SagerNet/sing-{family}/rule-set/{tag}.srs")}),
            );
        }
    };
    // 特权后台只在自己的受保护目录创建内置规则，客户端不能传入文件路径。
    let base = if let Some(dir) = cache_root {
        dir.to_owned()
    } else if unsafe { libc::geteuid() } == 0 {
        PathBuf::from("/private/var/db/io.localproxy.manager")
    } else {
        crate::storage::runtime_dir(Path::new(
            &std::env::var_os("HOME").context("无法定位本机规则目录")?,
        ))
    };
    let dir = base.join("rules/2026-12-07");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{tag}.srs"));
    if !fs::read(&path).is_ok_and(|existing| existing == contents) {
        crate::private_write(&path, contents)?;
    }
    Ok(json!({"type":"local","tag":tag,"format":"binary","path":path}))
}

pub(crate) fn persist_mixed_rules(runtime: &mut Value, state: &Path) -> Result<()> {
    let Some(rules) = runtime["route"]["rule_set"].as_array_mut() else {
        return Ok(());
    };
    for rule in rules {
        let tag = rule["tag"].as_str().unwrap_or_default();
        if rule["type"] != "local" || !matches!(tag, "geosite-builtin-cn" | "geoip-builtin-cn") {
            continue;
        }
        let old = Path::new(rule["path"].as_str().context("已验收的规则缺少文件路径")?);
        let version = old
            .parent()
            .and_then(Path::file_name)
            .context("规则版本目录无效")?;
        let dir = state.join("rules").join(version);
        let dest = dir.join(format!("{tag}.srs"));
        if !dest.try_exists()? {
            if old.try_exists()? {
                fs::create_dir_all(&dir)?;
                crate::private_write(&dest, &fs::read(old)?)?;
            } else {
                let bundled = definition(tag, Some(state))?;
                ensure!(
                    bundled["path"].as_str().map(Path::new) == Some(&dest),
                    "无法恢复已验收的规则版本 {}",
                    old.display()
                );
            }
        }
        rule["path"] = json!(dest);
    }
    Ok(())
}
