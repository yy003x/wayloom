use anyhow::{Context, Result};
use serde_json::{Value, json};
#[cfg(not(windows))]
use std::path::PathBuf;
use std::{fs, path::Path};

macro_rules! service_data {
    ($tag:expr, $($name:literal),+) => {
        match $tag {
            $(concat!("geosite-preset-", $name) => Some(include_bytes!(
                concat!("../../config/sing-box/rules/services/geosite-", $name, ".srs")
            ).as_slice()),)+
            _ => None,
        }
    };
}

pub(crate) fn definition(tag: &str, cache_root: Option<&Path>) -> Result<Value> {
    let contents: &[u8] = match tag {
        "geosite-builtin-cn" => include_bytes!("../../config/sing-box/rules/geosite-cn.srs"),
        "geoip-builtin-cn" => include_bytes!("../../config/sing-box/rules/geoip-cn.srs"),
        tag if tag.starts_with("geosite-preset-") => service_data!(
            tag,
            "anthropic",
            "apple",
            "blizzard",
            "cursor",
            "futu",
            "github",
            "google",
            "hbo",
            "homebrew",
            "huggingface",
            "microsoft",
            "netflix",
            "nintendo",
            "openai",
            "playstation",
            "private",
            "reddit",
            "telegram",
            "tiktok",
            "twitter",
            "youtube"
        )
        .context("未随包分发的服务规则集")?,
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
        crate::platform::storage::runtime_dir(Path::new(
            &std::env::var_os("HOME").context("无法定位本机规则目录")?,
        ))
    };
    let dir = base.join(if tag.starts_with("geosite-preset-") {
        "rules/services-2e7430fc"
    } else {
        "rules/2026-12-07"
    });
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{tag}.srs"));
    if !fs::read(&path).is_ok_and(|existing| existing == contents) {
        crate::private_write(&path, contents)?;
    }
    Ok(json!({"type":"local","tag":tag,"format":"binary","path":path}))
}
