use serde_json::json;
use std::path::{Path, PathBuf};

// 使用发行的签名包作为输入，内核渲染会像 TUN 后台一样独立验签。
pub fn attach_pack(doc: &mut serde_json::Value, catalog: bool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let path = std::env::var_os("WAYLOOM_TEST_RULE_PACK")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .find(|p| p.join("core/Cargo.toml").is_file())
                .expect("找不到 Wayloom 工作区");
            root.join("../wayloom-rules/dist/wayloom-rules.json")
        });
    let text = std::fs::read_to_string(path).expect("请用 WAYLOOM_TEST_RULE_PACK 指定签名包");
    let pack: serde_json::Value = serde_json::from_str(&text).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(pack["manifest"].as_str().unwrap()).unwrap();
    let file = |name: &str| {
        STANDARD
            .decode(pack["files"][name].as_str().unwrap())
            .unwrap()
    };
    let tags = String::from_utf8(file("lookup/tags.txt")).unwrap();
    doc["rule_pack"] = json!({"id":format!("{:x}",Sha256::digest(text.as_bytes())),
        "version":manifest["version"], "tags":tags.lines().collect::<Vec<_>>(),
        "services":serde_json::from_slice::<serde_json::Value>(&file("services.json")).unwrap(),
        "transport":text});
    if catalog {
        doc["service_rules"] = serde_json::from_slice(&file("system-rules.json")).unwrap();
    }
}
