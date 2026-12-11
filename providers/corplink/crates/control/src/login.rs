//! 登录凭据来自受管容器的只读文件，独立部署也可通过环境变量提供。

use std::fmt;

use openssl::symm::{encrypt, Cipher};

/// 登录方式，环境变量 `FEILIAN_LOGIN_METHOD`：`tps`（默认）或 `password`。
pub enum Login {
    /// 第三方授权，需要人工在网页中确认。
    Tps,
    /// 账号密码（v1 登录），无人值守。
    Password(Credentials),
}

pub struct Credentials {
    pub account: String,
    /// 账号类型：`email`、`mobile` 或 `userid`（后台配置的用户名）。
    pub account_type: &'static str,
    password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials").field("account_type", &self.account_type).finish_non_exhaustive()
    }
}

/// 需要人工处理、不应自动重试的失败：配置错误、凭据被拒绝、需要额外验证。
/// 自动重试可能触发企业账号锁定，进程应停住等待修正，而不是退出后由 Docker 重启。
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct NeedsAttention(pub String);

impl Login {
    pub fn from_env(company: &str, password_id: Option<&serde_json::Value>) -> Result<Login, NeedsAttention> {
        let var = |name| std::env::var(name).unwrap_or_default();
        let method = var("FEILIAN_LOGIN_METHOD");
        if method == "password-file" || password_id.is_some() {
            let id = var("WAYLOOM_PASSWORD_ID");
            if method != "password-file" || id.is_empty() || password_id.and_then(|v| v.as_str()) != Some(&id) {
                return Err(NeedsAttention("登录配置已更换，请从 Wayloom 重新启动飞连".into()));
            }
            let data = std::fs::read("/run/secrets/wayloom-corplink")
                .map_err(|_| NeedsAttention("无法读取保存的飞连凭据，请重新填写账号密码".into()))?;
            return Self::saved_password(company, &data);
        }
        Login::parse(&method, var("FEILIAN_USERNAME"), var("FEILIAN_PASSWORD"))
    }

    fn saved_password(company: &str, data: &[u8]) -> Result<Login, NeedsAttention> {
        #[derive(serde::Deserialize)]
        struct Saved { company: String, username: String, password: String }
        let saved: Saved = serde_json::from_slice(data)
            .map_err(|_| NeedsAttention("保存的飞连凭据无效，请重新填写账号密码".into()))?;
        if saved.company != company {
            return Err(NeedsAttention("保存的凭据属于其他企业，请重新填写账号密码".into()));
        }
        Login::parse("password", saved.username, saved.password)
    }

    pub fn parse(method: &str, account: String, password: String) -> Result<Login, NeedsAttention> {
        match method {
            "" | "tps" => Ok(Login::Tps),
            "password" => {
                let account = account.trim().to_string();
                if account.is_empty() || password.is_empty() {
                    return Err(NeedsAttention("飞连账号和密码不能为空".into()));
                }
                let account_type = account_type(&account);
                Ok(Login::Password(Credentials { account, account_type, password }))
            }
            _ => Err(NeedsAttention("FEILIAN_LOGIN_METHOD 只能是 tps 或 password".into())),
        }
    }
}

/// 含 `@` 为邮箱，`1` 开头的 11 位数字为手机号，其余为用户名（与 corplink-rs 的默认值 `userid` 一致）。
fn account_type(account: &str) -> &'static str {
    if account.contains('@') {
        "email"
    } else if account.len() == 11 && account.starts_with('1') && account.bytes().all(|b| b.is_ascii_digit()) {
        "mobile"
    } else {
        "userid"
    }
}

/// v1 登录的密码字段：AES-256-CBC + PKCS7，小写十六进制。
/// key 为 `md5("9007199254740991")` 的十六进制文本，iv 为 `sha1(key)` 十六进制的前 16 个字符
/// （算法来自 corplink-rs 的 `feilian_v1_encrypt_password`）。密文固定可重放，与密码同等保护。
const KEY: &[u8; 32] = b"8bfa9ad090fbbf87e518f1ce24a93eee";
const IV: &[u8; 16] = b"fbfae671950f423b";

impl Credentials {
    pub fn encrypted_password(&self) -> anyhow::Result<String> {
        encrypt_password(&self.password)
    }
}

fn encrypt_password(password: &str) -> anyhow::Result<String> {
    let data = encrypt(Cipher::aes_256_cbc(), KEY, Some(IV), password.as_bytes())
        .map_err(|_| anyhow::anyhow!("加密密码失败"))?;
    Ok(data.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use openssl::hash::{hash, MessageDigest};

    use super::*;

    fn hex(data: &[u8]) -> String {
        data.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn key_and_iv_follow_the_documented_derivation() {
        let key = hex(&hash(MessageDigest::md5(), b"9007199254740991").unwrap());
        assert_eq!(key.as_bytes(), KEY);
        let iv = hex(&hash(MessageDigest::sha1(), key.as_bytes()).unwrap());
        assert_eq!(&iv.as_bytes()[..16], IV);
    }

    #[test]
    fn encrypts_like_the_reference_vector() {
        // 由 Python cryptography 独立计算。
        assert_eq!(encrypt_password("test-password").unwrap(), "fbc571b563a8e55d5f2320ac8eabcb16");
    }

    #[test]
    fn parses_method_and_derives_account_type() {
        let parse = |m: &str, a: &str, p: &str| Login::parse(m, a.into(), p.into());
        assert!(matches!(parse("", "", ""), Ok(Login::Tps)));
        assert!(matches!(parse("tps", "", ""), Ok(Login::Tps)));
        let Ok(Login::Password(c)) = parse("password", " me@example.com ", "pw") else { panic!() };
        assert_eq!((c.account.as_str(), c.account_type), ("me@example.com", "email"));
        let Ok(Login::Password(c)) = parse("password", "13800000000", "pw") else { panic!() };
        assert_eq!(c.account_type, "mobile");
        let Ok(Login::Password(c)) = parse("password", "zhangsan", "pw") else { panic!() };
        assert_eq!(c.account_type, "userid");
        for (m, a, p) in [("password", "me@example.com", ""), ("password", "", "pw"), ("ldap", "a@b", "pw")] {
            assert!(parse(m, a, p).is_err(), "{m} {a}");
        }
    }

    #[test]
    fn saved_password_is_bound_to_the_company() {
        let record = br#"{"company":"test","username":"alice","password":" a\"b "}"#;
        let Ok(Login::Password(c)) = Login::saved_password("test", record) else { panic!() };
        assert_eq!(c.password, " a\"b ");
        assert!(Login::saved_password("other", record).is_err());
        assert!(Login::saved_password("test", b"{}").is_err());
    }

    #[test]
    fn debug_output_hides_the_password() {
        let Ok(Login::Password(c)) = Login::parse("password", "me@example.com".into(), "secret-pw".into()) else { panic!() };
        let text = format!("{c:?}");
        assert!(!text.contains("secret-pw") && !text.contains("me@example.com"), "{text}");
    }
}
