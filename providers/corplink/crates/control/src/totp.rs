//! RFC 6238 TOTP（HMAC-SHA1，30 秒步长，6 位），用于建连时的二次验证码。

use anyhow::{Context, Result};
use hmac::{Hmac, Mac};
use sha1::Sha1;

const STEP: u64 = 30;
const DIGITS: u32 = 6;

/// `unix_time` 时刻的动态码；`secret` 为 base32（可带或不带填充）。
pub fn code(secret: &str, unix_time: u64) -> Result<String> {
    let key = base32::decode(base32::Alphabet::RFC4648 { padding: false }, secret.trim().trim_end_matches('='))
        .context("TOTP 密钥不是有效的 base32")?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).expect("HMAC 接受任意长度密钥");
    mac.update(&(unix_time / STEP).to_be_bytes());
    let h = mac.finalize().into_bytes();
    let offset = usize::from(h[h.len() - 1] & 0x0f);
    let n = u32::from_be_bytes([h[offset], h[offset + 1], h[offset + 2], h[offset + 3]]) & 0x7fff_ffff;
    Ok(format!("{:0width$}", n % 10u32.pow(DIGITS), width = DIGITS as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc6238_sha1_vectors() {
        // RFC 6238 附录 B 的密钥 "12345678901234567890"，取 8 位结果的后 6 位。
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        for (time, expected) in [(59, "287082"), (1111111109, "081804"), (1234567890, "005924"), (2000000000, "279037")] {
            assert_eq!(code(secret, time).unwrap(), expected, "t={time}");
        }
        assert_eq!(code("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ====", 59).unwrap(), "287082");
        assert!(code("not base32!", 0).is_err());
    }
}
