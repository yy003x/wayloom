use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/platform/macos/socket_peer.c");
    println!("cargo:rerun-if-changed=src/platform/macos/tun_dns.m");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut objects = Vec::new();
    for source in ["socket_peer.c", "tun_dns.m"] {
        let object = out.join(source).with_extension("o");
        let compiled = Command::new("xcrun")
            .args([
                "--sdk",
                "macosx",
                "clang",
                "-arch",
                arch,
                "-mmacosx-version-min=14.0",
                "-O2",
                "-c",
            ])
            .arg(PathBuf::from("src/platform/macos").join(source))
            .arg("-o")
            .arg(&object)
            .status()
            .expect("无法运行 macOS 编译器");
        assert!(compiled.success(), "无法编译 {source}");
        objects.push(object);
    }
    let archived = Command::new("xcrun")
        .args(["--sdk", "macosx", "ar", "rcs"])
        .arg(out.join("libwayloom_macos.a"))
        .args(objects)
        .status()
        .expect("无法运行 ar");
    assert!(archived.success(), "无法生成 macOS 平台静态库");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=wayloom_macos");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=SystemConfiguration");
    println!("cargo:rustc-link-lib=proc");
}
