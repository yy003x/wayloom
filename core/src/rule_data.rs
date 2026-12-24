use crate::{Profile, config::Rule};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

const PUBLIC_KEY: &str = "YlsVO0CNoK4rJ71Rcb0yfZIxy09VpdrqkKF7RrYEA00=";
const LIMIT: usize = 6 << 20;
const CORP: &str = "corplink-rules.json";

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Service {
    pub id: String,
    pub label: String,
}

// 配置事务只切换不可变文件的摘要。后台接收签名数据，不接收用户指定的路径。
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub id: String,
    pub version: String,
    pub services: Vec<Service>,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    manifest: String,
    signature: String,
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    sha256: BTreeMap<String, String>,
}

pub(crate) struct Pack {
    pub selection: Selection,
    pub rules: Vec<Rule>,
    pub index: Vec<u8>,
    sets: BTreeMap<String, Vec<u8>>,
    corp_hash: String,
}

pub(crate) fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn object(id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "规则摘要无效"
    );
    #[cfg(not(windows))]
    ensure!(
        unsafe { libc::geteuid() } != 0,
        "TUN 后台需要随快照传入签名规则"
    );
    Ok(crate::layout::home()?
        .join(".wayloom/rules")
        .join(format!("{id}.json")))
}

pub(crate) fn store(data: &[u8]) -> Result<String> {
    let id = digest(data);
    let path = object(&id)?;
    fs::create_dir_all(path.parent().unwrap())?;
    if !fs::read(&path).is_ok_and(|b| b == data) {
        crate::private_write(&path, data)?;
    }
    Ok(id)
}

pub(crate) fn stored(id: &str) -> Result<String> {
    let path = object(id)?;
    ensure!(
        path.metadata()
            .context("找不到规则版本，请重新导入规则包")?
            .len()
            <= LIMIT as u64,
        "规则文件过大"
    );
    let data = fs::read_to_string(path)?;
    ensure!(
        digest(data.as_bytes()) == id,
        "本机规则数据损坏，请重新导入"
    );
    Ok(data)
}

fn tag_path(tag: &str) -> Result<String> {
    Ok(match tag {
        "geoip-builtin-cn" => "rules/geoip-cn.srs".into(),
        "geoip-builtin-overseas" => "rules/geoip-overseas.srs".into(),
        "geosite-builtin-cn" => "rules/geosite-cn.srs".into(),
        "retry-cn" | "retry-overseas" => format!("lookup/{tag}.srs"),
        _ => {
            let name = tag
                .strip_prefix("geosite-preset-")
                .context("未知系统规则集")?;
            ensure!(
                !name.is_empty()
                    && name.len() <= 70
                    && name.bytes().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || b"-!_@".contains(&c)),
                "非法规则集名称"
            );
            format!(
                "rules/services/geosite-{}.srs",
                name.replace("-!cn", "-non-cn")
            )
        }
    })
}

impl Pack {
    pub fn verify(text: &str) -> Result<Self> {
        ensure!(text.len() <= LIMIT, "规则包超过 6 MiB");
        let archive: Archive =
            serde_json::from_str(text).context("请导入 wayloom-rules.json 签名包")?;
        UnparsedPublicKey::new(&ED25519, STANDARD.decode(PUBLIC_KEY)?)
            .verify(
                archive.manifest.as_bytes(),
                &STANDARD.decode(archive.signature)?,
            )
            .map_err(|_| anyhow::anyhow!("规则包签名无效"))?;
        let mut manifest: Manifest = serde_json::from_str(&archive.manifest)?;
        let corp_hash = manifest
            .sha256
            .remove(CORP)
            .context("签名清单缺少内网文件摘要")?;
        ensure!(
            archive.files.keys().eq(manifest.sha256.keys()),
            "规则包文件清单不一致"
        );
        let mut files = BTreeMap::new();
        for (name, encoded) in archive.files {
            let data = STANDARD.decode(encoded)?;
            ensure!(
                manifest.sha256[&name] == digest(&data),
                "规则文件校验失败 {name}"
            );
            files.insert(name, data);
        }
        let mut take = |name: &str| {
            files
                .remove(name)
                .with_context(|| format!("规则包缺少 {name}"))
        };
        let services: Vec<Service> = serde_json::from_slice(&take("services.json")?)?;
        let mut names = HashSet::new();
        for service in &services {
            ensure!(
                !service.id.is_empty()
                    && service.id.len() <= 64
                    && service
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                    && !matches!(
                        service.id.as_str(),
                        "direct" | "selected" | "corplink" | "General" | "Leisure" | "Checks"
                    )
                    && !service.label.trim().is_empty()
                    && names.insert(&service.id)
                    && (service.label == service.id || names.insert(&service.label)),
                "服务标识或名称无效或重复"
            );
        }
        ensure!(
            ["Mainland", "Overseas", "Other"]
                .iter()
                .all(|id| services.iter().any(|s| s.id == *id)),
            "缺少地区或兜底服务"
        );
        let rules: Vec<Rule> = serde_json::from_slice(&take("system-rules.json")?)?;
        ensure!(!rules.is_empty(), "系统规则为空");
        for rule in &rules {
            let id = crate::config::resolve_service_id(&services, &rule.outbound);
            ensure!(services.iter().any(|s| s.id == id), "未定义的服务组");
        }
        let tags: Vec<_> = String::from_utf8(take("lookup/tags.txt")?)?
            .lines()
            .map(str::to_owned)
            .collect();
        let index = take("lookup/lookup.srs")?;
        let mut sets = BTreeMap::new();
        for tag in tags
            .iter()
            .map(String::as_str)
            .chain(["retry-cn", "retry-overseas"])
        {
            let data = take(&tag_path(tag)?)?;
            ensure!(
                data.starts_with(b"SRS") && sets.insert(tag.to_owned(), data).is_none(),
                "无效或重复的规则集 {tag}"
            );
        }
        ensure!(
            index.starts_with(b"SRS") && sets.contains_key("geosite-preset-private"),
            "规则查询索引或私网规则缺失"
        );
        let selection = Selection {
            id: digest(text.as_bytes()),
            version: manifest.version,
            services,
            tags,
            previous: None,
            transport: None,
        };
        Ok(Self {
            selection,
            rules,
            index,
            sets,
            corp_hash,
        })
    }

    pub fn verify_corp(&self, raw: &str) -> Result<()> {
        ensure!(
            self.corp_hash == digest(raw.as_bytes()),
            "飞连清单与签名版本不符"
        );
        crate::corplink::CorpRules::parse(raw)?;
        Ok(())
    }

    pub fn bytes(&self, tag: &str) -> Option<&[u8]> {
        self.sets.get(tag).map(Vec::as_slice)
    }
}

impl Profile {
    pub(crate) fn rule_data(&self) -> Result<Option<Pack>> {
        let Some(ref chosen) = self.rule_pack else {
            return Ok(None);
        };
        let raw;
        let text = match &chosen.transport {
            Some(t) => t,
            None => {
                raw = stored(&chosen.id)?;
                &raw
            }
        };
        let pack = Pack::verify(text)?;
        let actual = &pack.selection;
        ensure!(
            actual.id == chosen.id
                && actual.version == chosen.version
                && actual.tags == chosen.tags
                && actual.services == chosen.services,
            "本地规则版本与签名包不匹配"
        );
        Ok(Some(pack))
    }
}

pub(crate) fn definition(
    pack: Option<&Pack>,
    tag: &str,
    cache_root: Option<&Path>,
) -> Result<Value> {
    if pack.is_none() && legacy_tag(tag) {
        return cached_legacy(tag, cache_root);
    }
    let Some(contents) = pack.and_then(|p| p.bytes(tag)) else {
        ensure!(
            !is_local(tag),
            "缺少规则集 {tag}，请在系统服务中导入完整规则包"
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
    #[cfg(windows)]
    let base = cache_root.context("缺少 Windows 规则目录")?.to_owned();
    #[cfg(not(windows))]
    let base = if let Some(dir) = cache_root {
        dir.to_owned()
    } else if unsafe { libc::geteuid() } == 0 {
        PathBuf::from("/private/var/db/io.wayloom.manager")
    } else {
        crate::layout::home()?.join(".wayloom/run")
    };
    // 文件内容寻址，候选版本和上一个运行版本能够同时存在。
    let dir = base.join("rules/objects");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.srs", digest(contents)));
    if !fs::read(&path).is_ok_and(|existing| existing == contents) {
        crate::private_write(&path, contents)?;
    }
    Ok(json!({"type":"local","tag":tag,"format":"binary","path":path}))
}

// 旧版运行目录可能保留已用过的库。这里只保存其摘要，缺失时须导入签名包。
static LEGACY: std::sync::LazyLock<BTreeMap<String, String>> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("legacy_rule_hashes.json")).unwrap()
});

pub fn legacy_tag(tag: &str) -> bool {
    tag_path(tag).is_ok_and(|path| LEGACY.contains_key(&path))
}

fn cached_legacy(tag: &str, cache: Option<&Path>) -> Result<Value> {
    let expected = &LEGACY[&tag_path(tag)?];
    #[cfg(not(windows))]
    if unsafe { libc::geteuid() } == 0 {
        return verified_legacy(
            tag,
            expected,
            [PathBuf::from("/private/var/db/io.wayloom.manager")],
        );
    }
    let run = crate::layout::home()?.join(".wayloom/run");
    verified_legacy(tag, expected, user_cache_dirs(cache, &run))
}

fn user_cache_dirs(cache: Option<&Path>, run: &Path) -> Vec<PathBuf> {
    let mut bases: Vec<_> = cache.into_iter().map(Path::to_owned).collect();
    #[cfg(not(windows))]
    bases.push(run.join("sing-box"));
    // Windows 校验候选配置时 cache 指向临时目录，旧版缓存仍在用户的固定运行目录。
    bases.push(run.join("service"));
    #[cfg(not(windows))]
    bases.push(run.to_owned());
    bases
}

fn verified_legacy(
    tag: &str,
    expected: &str,
    bases: impl IntoIterator<Item = PathBuf>,
) -> Result<Value> {
    let name = tag.replace("!", "non-");
    let folder = if tag.starts_with("geosite-preset-") {
        "services-2e7430fc"
    } else {
        "2026-12-07"
    };
    for base in bases {
        let file = base.join("rules").join(folder).join(format!("{name}.srs"));
        if fs::read(&file).is_ok_and(|data| digest(&data) == expected) {
            return Ok(json!({"type":"local","tag":tag,"format":"binary","path":file}));
        }
    }
    anyhow::bail!("旧缓存缺少 {tag}，请在系统服务中导入完整规则包")
}

#[test]
fn temporary_candidate_uses_only_verified_service_cache() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let run = dir.path().join("run");
    let candidate = dir.path().join("candidate");
    let path = run.join("service/rules/2026-12-07/geoip-builtin-cn.srs");
    fs::create_dir_all(path.parent().unwrap())?;
    let pack = Pack::verify(&test_pack())?;
    // 测试包可以随发布更新，不能假定其中的 IP 库一直等于 1.0.3 的快照。
    let data = pack.bytes("geoip-builtin-cn").unwrap();
    let expected = digest(data);
    let read = || {
        verified_legacy(
            "geoip-builtin-cn",
            &expected,
            user_cache_dirs(Some(&candidate), &run),
        )
    };
    fs::write(&path, data)?;
    assert_eq!(read()?["path"], json!(path));
    fs::write(&path, b"SRS")?;
    assert!(read().is_err());
    Ok(())
}

pub fn is_local(tag: &str) -> bool {
    tag.starts_with("geosite-preset-")
        || tag.starts_with("geosite-builtin-")
        || tag.starts_with("geoip-builtin-")
        || tag.starts_with("retry-")
}

#[cfg(test)]
pub fn test_pack() -> String {
    std::fs::read_to_string(
        std::env::var_os("WAYLOOM_TEST_RULE_PACK")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../wayloom-rules/dist/wayloom-rules.json")
            }),
    )
    .expect("请用 WAYLOOM_TEST_RULE_PACK 指定发布的签名规则包")
}

#[cfg(test)]
pub fn test_selection() -> Selection {
    let text = test_pack();
    let mut selection = Pack::verify(&text).unwrap().selection;
    selection.transport = Some(text);
    selection
}
