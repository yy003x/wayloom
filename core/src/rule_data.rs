#[cfg(windows)]
use anyhow::Context;
use anyhow::Result;
use serde_json::{Value, json};
#[cfg(not(windows))]
use std::path::PathBuf;
use std::{fs, path::Path};

pub(crate) const BUNDLED_TAGS: &str = include_str!("../../config/sing-box/rules/lookup/tags.txt");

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

pub(crate) fn bundled_contents(tag: &str) -> Option<&'static [u8]> {
    match tag {
        "retry-cn" => Some(include_bytes!(
            "../../config/sing-box/rules/lookup/retry-cn.srs"
        )),
        "retry-overseas" => Some(include_bytes!(
            "../../config/sing-box/rules/lookup/retry-overseas.srs"
        )),
        "geosite-builtin-cn" => Some(include_bytes!("../../config/sing-box/rules/geosite-cn.srs")),
        "geoip-builtin-cn" => Some(include_bytes!("../../config/sing-box/rules/geoip-cn.srs")),
        "geoip-builtin-overseas" => Some(include_bytes!(
            "../../config/sing-box/rules/geoip-overseas.srs"
        )),
        "geosite-preset-geolocation-!cn" => Some(include_bytes!(
            "../../config/sing-box/rules/services/geosite-geolocation-non-cn.srs"
        )),
        _ => service_data!(
            tag,
            "anthropic",
            "apple",
            "blizzard",
            "cursor",
            "futu",
            "github",
            "google",
            "google-gemini",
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
        ),
    }
}

pub(crate) fn definition(tag: &str, cache_root: Option<&Path>) -> Result<Value> {
    let Some(contents) = bundled_contents(tag) else {
        anyhow::ensure!(
            !tag.starts_with("geosite-preset-"),
            "未随包分发的服务规则集"
        );
        let family = if tag.starts_with("geosite-") {
            "geosite"
        } else {
            "geoip"
        };
        return Ok(
            json!({"type":"remote","tag":tag,"format":"binary","url":format!("https://raw.githubusercontent.com/SagerNet/sing-{family}/rule-set/{tag}.srs")}),
        );
    };
    // 特权后台只在自己的受保护目录创建内置规则，客户端不能传入文件路径。
    #[cfg(windows)]
    let base = cache_root.context("缺少 Windows 规则目录")?;
    #[cfg(not(windows))]
    let base = if let Some(dir) = cache_root {
        dir.to_owned()
    } else if unsafe { libc::geteuid() } == 0 {
        PathBuf::from("/private/var/db/io.wayloom.manager")
    } else {
        crate::layout::home()?.join(".wayloom/run")
    };
    let dir = base.join(if tag.starts_with("geosite-preset-") {
        "rules/services-2e7430fc"
    } else {
        "rules/2026-12-07"
    });
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.srs", tag.replace('!', "non-")));
    if !fs::read(&path).is_ok_and(|existing| existing == contents) {
        crate::private_write(&path, contents)?;
    }
    Ok(json!({"type":"local","tag":tag,"format":"binary","path":path}))
}
