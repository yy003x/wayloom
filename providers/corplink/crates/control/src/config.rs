//! `config.json`：部署配置与登录态（设备身份、WireGuard 密钥、TOTP 密钥、授权状态）。
//!
//! 只解析本程序用到的字段；保存时保留用户配置中的其他字段。
//! 保存采用同目录临时文件 + rename，崩溃不会留下截断的登录态。

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};

/// 默认的 TPS 授权平台（飞书）。
pub const DEFAULT_PLATFORM: &str = "lark";
/// 默认接口名，同时决定 cookie 文件名 `<name>_cookies.json`。
pub const DEFAULT_INTERFACE: &str = "corplink";
const DEFAULT_DEVICE_NAME: &str = "feilian-docker";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// 需要重新授权。
    Init,
    /// 已授权，cookie 有效。
    Login,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RouteMode {
    /// 只使用服务端下发的内网路由。
    #[default]
    Split,
    /// 使用服务端下发的全隧道路由。
    Full,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    pub company_name: String,
    #[serde(default)]
    pub server: Option<String>,
    /// 已采用企业发现服务的网关证书时，每次启动重新获取，以便签发方轮换证书。
    /// 显式 false 表示手工部署，只使用原有 TLS 与本地 CA。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_gateway_tls: Option<bool>,
    /// TPS 授权平台别名，例如 `lark`。
    #[serde(default)]
    pub platform: Option<String>,
    /// TOTP 密钥（base32），授权后由服务端下发。
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub public_key: Option<String>,
    #[serde(default)]
    pub private_key: Option<String>,
    #[serde(default)]
    pub interface_name: Option<String>,
    #[serde(default)]
    pub state: Option<State>,
    /// 只连接该名称的节点（服务端节点 `en_name`）。
    #[serde(default)]
    pub vpn_server_name: Option<String>,
    #[serde(default)]
    pub vpn_select_strategy: Option<String>,
    #[serde(default)]
    pub vpn_additional_routes: Option<Vec<String>>,
    #[serde(default)]
    pub vpn_additional_domains: Option<Vec<String>>,
    #[serde(default)]
    pub vpn_allowed_routes: Option<Vec<String>>,
    #[serde(default)]
    pub vpn_disallowed_routes: Option<Vec<String>>,
    #[serde(default)]
    pub route_mode: Option<RouteMode>,
    /// 容器内 SOCKS5 监听地址，默认 `0.0.0.0:1080`。
    #[serde(default)]
    pub socks5_listen: Option<String>,
    #[serde(default)]
    pub socks5_username: Option<String>,
    #[serde(default)]
    pub socks5_password: Option<String>,
    /// 覆盖服务端的外层协议：`udp` 或 `tcp`。
    #[serde(default)]
    pub force_protocol: Option<String>,
    /// 本程序不使用的字段，原样保留。
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
    #[serde(skip)]
    path: PathBuf,
}

/// 解码 base64 的 32 字节 WireGuard 密钥。错误信息不包含密钥本身。
pub fn decode_key(key: &str) -> Result<[u8; 32]> {
    BASE64
        .decode(key.trim())
        .ok()
        .and_then(|k| k.try_into().ok())
        .context("WireGuard 密钥不是 32 字节的 base64")
}

impl Config {
    /// 读取配置并补齐设备 ID 与密钥；有补齐时立即保存。
    pub fn load(path: impl AsRef<Path>) -> Result<Config> {
        Self::load_for_startup(path, false)
    }

    pub fn load_for_startup(path: impl AsRef<Path>, exclusive_data: bool) -> Result<Config> {
        let path = path.as_ref();
        clean_interrupted_writes(path, exclusive_data).context("清理中断写入的配置和会话文件")?;
        let text = fs::read_to_string(path).with_context(|| format!("读取 {}", path.display()))?;
        let mut conf: Config = serde_json::from_str(&text).map_err(|e| {
            anyhow::anyhow!("配置格式错误：{} 第 {} 行第 {} 列", path.display(), e.line(), e.column())
        })?;
        conf.path = path.to_path_buf();
        let mut changed = false;
        // main 的配置反序列化要求 username 存在；TPS 不使用其值。
        if !conf.other.contains_key("username") {
            conf.other.insert("username".into(), serde_json::Value::String(String::new()));
            changed = true;
        }
        if conf.interface_name.as_deref().is_none_or(str::is_empty) {
            conf.interface_name = Some(DEFAULT_INTERFACE.into());
            changed = true;
        }
        if conf.device_name.as_deref().is_none_or(str::is_empty) {
            conf.device_name = Some(DEFAULT_DEVICE_NAME.into());
            changed = true;
        }
        // 设备 ID 标识这台安装，不能由设备名派生，否则同名设备会共用身份。
        if conf.device_id.as_deref().is_none_or(str::is_empty) {
            conf.device_id = Some(format!("{:032x}", rand::random::<u128>()));
            changed = true;
        }
        let secret = match conf.private_key.as_deref() {
            Some(k) => StaticSecret::from(decode_key(k)?),
            None => {
                let secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
                conf.private_key = Some(BASE64.encode(secret.to_bytes()));
                changed = true;
                secret
            }
        };
        let public = BASE64.encode(PublicKey::from(&secret).to_bytes());
        if conf.public_key.as_deref() != Some(public.as_str()) {
            conf.public_key = Some(public);
            changed = true;
        }
        if changed {
            conf.save()?;
        }
        Ok(conf)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self).context("序列化配置")?;
        text.push('\n');
        write_atomic(&self.path, text.as_bytes()).with_context(|| format!("写入 {}", self.path.display()))
    }

    pub fn platform(&self) -> &str {
        self.platform.as_deref().filter(|p| !p.is_empty()).unwrap_or(DEFAULT_PLATFORM)
    }

    pub fn interface(&self) -> &str {
        self.interface_name.as_deref().unwrap_or(DEFAULT_INTERFACE)
    }

    pub fn device_id(&self) -> &str {
        self.device_id.as_deref().unwrap_or_default()
    }

    pub fn public_key(&self) -> &str {
        self.public_key.as_deref().unwrap_or_default()
    }

    pub fn private_key(&self) -> Result<[u8; 32]> {
        decode_key(self.private_key.as_deref().unwrap_or_default())
    }

    pub fn cookie_file(&self) -> PathBuf {
        self.path.with_file_name(format!("{}_cookies.json", self.interface()))
    }
}

fn data_directory(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

fn clean_interrupted_writes(path: &Path, exclusive_data: bool) -> io::Result<()> {
    let dir = data_directory(path);
    let directory = fs::File::open(dir)?;
    // 写入者在创建临时文件前持共享锁。进程退出时内核释放锁，下一次启动即可回收残留。
    directory.lock()?;
    let config_name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "缺少文件名"))?;
    let credential = |name: &[u8]| name == config_name.as_encoded_bytes()
        || name.strip_suffix(b"_cookies.json").is_some_and(|s| !s.is_empty());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(stem) = name.as_encoded_bytes().strip_prefix(b".").and_then(|s| s.strip_suffix(b".tmp")) else {
            continue;
        };
        let mut parts = stem.rsplitn(2, |&c| c == b'.');
        let nonce = parts.next().unwrap_or_default();
        let current_tmp = parts.next().is_some_and(credential) && nonce.len() == 16
            && nonce.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c));
        // 旧版本不持目录锁。只有受管容器替换旧进程或来宾独占数据盘后才能清理固定名称。
        let legacy_tmp = exclusive_data && credential(stem);
        if (current_tmp || legacy_tmp) && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// 以 0600 权限原子替换文件。
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let directory = fs::File::open(data_directory(path))?;
    directory.lock_shared()?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "缺少文件名"))?);
    tmp_name.push(format!(".{:016x}.tmp", rand::random::<u64>()));
    let tmp = path.with_file_name(tmp_name);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = file.write_all(data).and_then(|()| file.sync_all()).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feilian-config-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn concurrent_writers_publish_complete_files() {
        let dir = temp_dir("concurrent");
        let path = dir.join("config.json");
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for byte in 0..8 {
                let (start, path) = (&start, &path);
                scope.spawn(move || {
                    let data = vec![byte; 16384];
                    start.wait();
                    write_atomic(path, &data).unwrap();
                });
            }
        });
        let data = fs::read(&path).unwrap();
        assert_eq!(data.len(), 16384);
        assert!(data.iter().all(|byte| *byte == data[0]));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_waits_for_writers_and_cleans_only_abandoned_credentials() {
        let dir = temp_dir("interrupted-writes");
        let config = dir.join("config.json");
        fs::write(&config, r#"{"company_name":"c"}"#).unwrap();
        let orphan = dir.join(".config.json.0123456789abcdef.tmp");
        let old_cookie = dir.join(".previous_cookies.json.1111111111111111.tmp");
        let unrelated = dir.join(".notes.json.1111111111111111.tmp");
        let invalid = dir.join(".config.json.personal.tmp");
        let active = dir.join(".corplink_cookies.json.2222222222222222.tmp");
        let legacy_config = dir.join(".config.json.tmp");
        let legacy_cookie = dir.join(".previous_cookies.json.tmp");
        let other_tmp = dir.join(".notes.json.tmp");
        let symlink = dir.join(".linked_cookies.json.tmp");
        std::os::unix::fs::symlink(&unrelated, &symlink).unwrap();
        for item in [&orphan, &old_cookie, &unrelated, &invalid, &active, &legacy_config, &legacy_cookie, &other_tmp] {
            fs::write(item, b"test").unwrap();
        }
        let directory = fs::File::open(&dir).unwrap();
        directory.lock_shared().unwrap();
        std::thread::scope(|scope| {
            let (started, waiting) = std::sync::mpsc::channel();
            let (finished, result) = std::sync::mpsc::channel();
            let load = scope.spawn(move || {
                started.send(()).unwrap();
                Config::load(&config).unwrap();
                finished.send(()).unwrap();
            });
            waiting.recv().unwrap();
            assert_eq!(result.recv_timeout(std::time::Duration::from_millis(100)), Err(std::sync::mpsc::RecvTimeoutError::Timeout));
            fs::rename(&active, dir.join("corplink_cookies.json")).unwrap();
            drop(directory);
            load.join().unwrap();
        });
        assert!(!orphan.exists() && !old_cookie.exists());
        assert!(legacy_config.is_file() && legacy_cookie.is_file());
        Config::load_for_startup(dir.join("config.json"), true).unwrap();
        assert!(!legacy_config.exists() && !legacy_cookie.exists());
        assert!(unrelated.exists() && invalid.exists() && other_tmp.exists() && symlink.is_symlink());
        assert_eq!(fs::read(dir.join("corplink_cookies.json")).unwrap(), b"test");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fills_identity_once_and_keeps_it() {
        let dir = temp_dir("identity");
        let mut ids = Vec::new();
        for (name, content) in [
            ("missing.json", r#"{"company_name":"c","device_name":"same"}"#),
            ("empty.json", r#"{"company_name":"c","device_name":"same","device_id":""}"#),
        ] {
            let file = dir.join(name);
            fs::write(&file, content).unwrap();
            let conf = Config::load(&file).unwrap();
            assert_eq!(conf.other["username"], "", "回滚到 main 时必须能读取新配置");
            assert_eq!(conf.device_id().len(), 32);
            let again = Config::load(&file).unwrap();
            assert_eq!(again.device_id(), conf.device_id());
            assert_eq!(again.private_key, conf.private_key);
            assert_eq!(again.public_key, conf.public_key);
            ids.push(conf.device_id().to_string());
        }
        assert_ne!(ids[0], ids[1], "设备 ID 不能由设备名派生");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn interrupted_discovery_keeps_the_declared_certificate_policy() {
        let dir = temp_dir("directory-policy");
        let file = dir.join("config.json");
        fs::write(&file, r#"{"company_name":"c"}"#).unwrap();
        let company: crate::api::Company = serde_json::from_str(
            r#"{"domain":"https://portal.example","enable_self_signed":true}"#).unwrap();
        company.save_initial_portal(&mut Config::load(&file).unwrap()).unwrap();
        let saved = Config::load(&file).unwrap();
        assert_eq!(saved.server.as_deref(), Some("https://portal.example"));
        assert_eq!(saved.directory_gateway_tls, Some(true));
        assert!(crate::api::Api::new(&saved).unwrap().use_company_gateway(&company).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn derives_public_key_from_private_key() {
        let dir = temp_dir("pubkey");
        let file = dir.join("config.json");
        // RFC 7748 6.1 的 Alice 私钥。
        let private = "dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo=";
        fs::write(&file, format!(r#"{{"company_name":"c","private_key":"{private}","public_key":"stale"}}"#)).unwrap();
        let conf = Config::load(&file).unwrap();
        assert_eq!(conf.public_key(), "hSDwCYkwp1R0i33ctD73Wg2/Og0mOBr066SpjqqbTmo=");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_unused_fields_and_owner_only_mode() {
        let dir = temp_dir("keep");
        let file = dir.join("config.json");
        fs::write(&file, r#"{"company_name":"c","username":"u","vpn_select_strategy":"latency","future":{"x":1},"state":"Login","route_mode":"full"}"#).unwrap();
        let conf = Config::load(&file).unwrap();
        assert_eq!(conf.state, Some(State::Login));
        assert_eq!(conf.route_mode, Some(RouteMode::Full));
        conf.save().unwrap();
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["username"], "u");
        assert_eq!(saved["vpn_select_strategy"], "latency");
        assert_eq!(saved["future"]["x"], 1);
        assert_eq!(saved["state"], "Login");
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "残留了临时文件");
        assert_eq!(conf.cookie_file(), dir.join("corplink_cookies.json"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn key_errors_do_not_echo_the_key() {
        let e = decode_key("c2VjcmV0LXRvby1zaG9ydA==").unwrap_err().to_string();
        assert!(!e.contains("c2VjcmV0"), "{e}");
    }

    #[test]
    fn malformed_config_errors_do_not_echo_credentials() {
        let dir = temp_dir("redaction");
        let file = dir.join("config.json");
        fs::write(&file, r#"{"company_name":"c","state":"secret-cookie-value"}"#).unwrap();
        let error = Config::load(&file).err().unwrap();
        assert!(!format!("{error:#}").contains("secret-cookie-value"));
        fs::remove_dir_all(dir).unwrap();
    }
}
