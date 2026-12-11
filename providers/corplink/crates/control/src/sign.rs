//! 飞连客户端的请求签名（`sign` 请求头），只有节点列表与建连两个接口需要。
//!
//! 密钥：HKDF-SHA256（输入为固定密钥，无盐，info 为 `企业代号|设备 ID`）派生 32 字节。
//! 签名：按位掩码选取请求字段依次拼接后做 HMAC-SHA256。
//! 头部：`v1;` + base64(protobuf{1: 密钥版本, 3: 字段掩码, 4: 签名})。

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

const SECRET: &[u8] = b"TOK@@AoNfRIX+3bla%";
const KEY_VERSION: u64 = 1;

/// 节点列表：方法、路径、查询串、正文摘要、Cookie、CSRF 令牌（字段 1–8）。
pub const LIST_VPN: u64 = 510;
/// 建连：方法、路径、查询串、正文摘要与 jwt-token（字段 1–4、9）。
pub const CONNECT_VPN: u64 = 542;

/// 参与签名的请求要素。
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub body: &'a str,
    pub cookie: &'a [u8],
    pub csrf: &'a str,
    pub jwt: &'a str,
}

fn key(company: &str, device_id: &str) -> [u8; 32] {
    let mut okm = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(None, SECRET)
        .expand(format!("{company}|{device_id}").as_bytes(), &mut okm)
        .expect("32 字节不超过 HKDF 输出上限");
    okm
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn header(mask: u64, company: &str, device_id: &str, r: &Request) -> String {
    let body_hash = if r.body.is_empty() { Vec::new() } else { Sha256::digest(r.body).to_vec() };
    // 下标即字段编号；0、6、8 号字段在客户端中恒为空。
    let fields: [&[u8]; 10] = [
        b"",
        r.method.as_bytes(),
        r.path.as_bytes(),
        r.query.as_bytes(),
        &body_hash,
        r.cookie,
        b"",
        r.csrf.as_bytes(),
        b"",
        r.jwt.as_bytes(),
    ];
    let mut mac = Hmac::<Sha256>::new_from_slice(&key(company, device_id)).expect("HMAC 接受任意长度密钥");
    for (i, f) in fields.iter().enumerate() {
        if mask & (1 << i) != 0 {
            mac.update(f);
        }
    }
    let signature = mac.finalize().into_bytes();
    let mut pb = Vec::with_capacity(40);
    varint(1 << 3, &mut pb);
    varint(KEY_VERSION, &mut pb);
    varint(3 << 3, &mut pb);
    varint(mask, &mut pb);
    varint((4 << 3) | 2, &mut pb);
    varint(signature.len() as u64, &mut pb);
    pb.extend_from_slice(&signature);
    format!("v1;{}", BASE64.encode(pb))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>(method: &'a str, path: &'a str, query: &'a str) -> Request<'a> {
        Request { method, path, query, body: "", cookie: b"", csrf: "", jwt: "" }
    }

    #[test]
    fn header_has_observed_wire_shape() {
        let h = header(LIST_VPN, "test", "test-device", &request("GET", "/", ""));
        let pb = BASE64.decode(h.strip_prefix("v1;").unwrap()).unwrap();
        assert_eq!(&pb[..7], &[0x08, 0x01, 0x18, 0xfe, 0x03, 0x22, 0x20]);
        assert_eq!(pb.len(), 7 + 32);
    }

    // 以下向量由 Python hashlib/hmac 独立生成。
    #[test]
    fn list_vpn_signature_covers_raw_cookie_bytes() {
        let r = Request { cookie: "device_name=测试".as_bytes(), ..request("GET", "/api/vpn/list", "timestamp=123") };
        assert_eq!(header(LIST_VPN, "test", "test-device", &r), "v1;CAEY/gMiIF1jPsy+5XZFVpEbSlT4/ZuHdSf0axAxYSyOZcVtuQrI");
    }

    #[test]
    fn connect_signature_covers_body_and_jwt_token() {
        let r = Request {
            body: r#"{"public_key":"synthetic","otp":""}"#,
            jwt: "synthetic.jwt.token",
            ..request("POST", "/vpn/conn", "app_version=3.3.17&timestamp=123")
        };
        assert_eq!(header(CONNECT_VPN, "test", "test-device", &r), "v1;CAEYngQiIDiahoyaFjeRwMOTsnY/0g9Eq2Ku/nsOL5P9t3G1ZolJ");
    }
}
