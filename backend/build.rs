use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/platform/macos/socket_peer.c");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let object = out.join("socket_peer.o");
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
            "src/platform/macos/socket_peer.c",
            "-o",
        ])
        .arg(&object)
        .status()
        .expect("无法运行 macOS C 编译器");
    assert!(compiled.success(), "无法编译 macOS 套接字检查");
    let archived = Command::new("xcrun")
        .args(["--sdk", "macosx", "ar", "rcs"])
        .arg(out.join("libsocket_peer.a"))
        .arg(object)
        .status()
        .expect("无法运行 ar");
    assert!(archived.success(), "无法生成套接字检查静态库");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=socket_peer");
    println!("cargo:rustc-link-lib=proc");
}
