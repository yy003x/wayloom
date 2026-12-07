import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tarfile


def version(value):
    return tuple(map(int, value.split(".")))


def set_minimum(bundle):
    path = bundle / "Info.plist"
    info = plistlib.loads(path.read_bytes())
    minimum = info["LSMinimumSystemVersion"]
    for binary in sorted(bundle.rglob("*")):
        if not binary.is_file() or not os.access(binary, os.X_OK):
            continue
        if binary == bundle / "Resources/corplink/bin/lima":
            # 上游 lima 是调用 limactl 的 POSIX shell 入口。
            if not binary.read_bytes().startswith(b"#!/bin/sh\n"):
                raise ValueError("lima 脚本格式异常")
            continue
        arches = subprocess.check_output(["lipo", "-archs", binary], text=True).split()
        if "arm64" not in arches:
            raise ValueError(f"{binary.name} 缺少 arm64 架构")
        if arches != ["arm64"]:
            thin = binary.with_suffix(".arm64")
            subprocess.run(["lipo", binary, "-thin", "arm64", "-output", thin], check=True)
            thin.chmod(binary.stat().st_mode)
            thin.replace(binary)
        report = subprocess.check_output(["otool", "-arch", "arm64", "-l", binary], text=True)
        target = re.search(r"cmd LC_BUILD_VERSION\s+cmdsize \d+\s+platform (?:MACOS|1)\s+minos ([\d.]+)", report, re.I)
        if not target:
            target = re.search(r"cmd LC_VERSION_MIN_MACOSX\s+cmdsize \d+\s+version ([\d.]+)", report)
        if not target:
            raise ValueError(f"{binary.name} 缺少可验证的 macOS 部署目标")
        minimum = max(minimum, target[1], key=version)
    if version(minimum) > version("15.0"):
        raise ValueError(f"依赖的部署目标 {minimum} 超出公开支持的 macOS 15.0")
    info["LSMinimumSystemVersion"] = minimum
    path.write_bytes(plistlib.dumps(info))
    print(f"安装包最低版本为 macOS {minimum}")


def pack_source(resources, stage):
    source = Path(os.environ["SING_BOX_SOURCE_DIR"]).resolve(strict=True)
    formula = (resources / "sing-box.rb").read_bytes()
    if (source / "sing-box.rb").read_bytes() != formula:
        raise ValueError("对应源码中的 sing-box.rb 与安装内核的构建配方不一致")
    patches = [p.decode() for p in re.findall(rb'^\s*file "(Patches/[^"]+)"', formula, re.M)]
    patch_hashes = {"Patches/sing-box/cronet-go.diff": "591c2c98a79346968dc9666112fb3ebeeeb351f2f6db188e82290f8b16cf13bf"}
    for patch in patches:
        if hashlib.sha256((source / patch).read_bytes()).hexdigest() != patch_hashes.get(patch):
            raise ValueError(f"对应源码的补丁与固定构建版本不一致：{patch}")
    sbom = json.loads((resources / "sbom.spdx.json").read_bytes())
    archive = next(f for f in sbom["files"] if f["SPDXID"] == "SPDXRef-File-sing-box")
    expected = next(c["checksumValue"] for c in archive["checksums"] if c["algorithm"] == "SHA256")
    with (source / archive["fileName"]).open("rb") as stream:
        if hashlib.sha256(stream.read()).hexdigest() != expected:
            raise ValueError("sing-box 上游源码归档与已安装内核的 SBOM 不一致")
    if stage.resolve().is_relative_to(source):
        raise ValueError("请选择独立的对应源码目录")
    with tarfile.open(stage / "sing-box-source.tar.gz", "w:gz") as output:
        # 只归档配方指定的文件，避免将本机目录、用户名和组名打进发布包。
        for name in ["sing-box.rb", archive["fileName"], *patches]:
            entry = source / name
            if entry.resolve(strict=True) != entry or not entry.is_file():
                raise ValueError(f"源码材料必须是普通文件：{name}")
            item = tarfile.TarInfo("sing-box-source/" + name)
            item.size = entry.stat().st_size
            with entry.open("rb") as stream:
                output.addfile(item, stream)
    sources = [
        "DMG 根目录的 sing-box-source.tar.gz 包含内核源码、Homebrew 构建配方和补丁。",
        "Go 依赖由上游源码中的 go.mod 与 go.sum 固定，可在源码目录执行 go mod download 获取。",
        "配方中使用的 Git 源码如下。检出指定提交后执行 git submodule update --init --recursive。",
    ]
    for url, revision in re.findall(rb'url "([^"]+\.git)",\s*revision: "([a-f0-9]{40})"', formula):
        sources.append(f"{url.decode()}  {revision.decode()}")
    (resources / "sing-box-source.txt").write_text("\n".join(sources) + "\n")


bundle, mode, stage = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
set_minimum(bundle)
if mode == "dmg":
    pack_source(bundle / "Resources", stage)
