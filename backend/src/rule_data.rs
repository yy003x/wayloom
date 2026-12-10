use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
};
#[cfg(not(windows))]
use std::path::PathBuf;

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
    #[cfg(windows)]
    let base = cache_root.context("缺少 Windows 规则目录")?;
    #[cfg(not(windows))]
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
