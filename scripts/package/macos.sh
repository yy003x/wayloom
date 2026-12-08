#!/bin/bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
source "$root/scripts/dev-env.sh"
fail() { echo "$*" >&2; exit 1; }
[[ $(uname -sm) == 'Darwin arm64' ]] || fail '首版需要 Apple Silicon Mac。'
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
mode=${1:-app}
identity=$(cat packaging/macos/local-signing.sha1)
sign=(--sign "$identity" --timestamp=none)
case $mode in
    app|local-dmg|dmg) ;;
    *) fail '用法：macos.sh app|local-dmg|dmg' ;;
esac
/usr/bin/security find-identity -p codesigning | awk -v cert="$identity" '$2==cert {found=1} END {exit !found}' ||
    fail "钥匙串缺少 Wayloom 的固定签名身份 $identity（需要证书及私钥）。"
stage=$(mktemp -d "$TMPDIR/package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
prefix=$(/bin/bash scripts/package/bottle.sh sing-box "$stage/bottles")
if [[ $mode == dmg ]]; then
    if [[ -z ${SING_BOX_SOURCE_DIR:-} ]]; then
        SING_BOX_SOURCE_DIR="$stage/kernel-source"
        /bin/bash scripts/package/prepare-source.sh "$prefix/.brew/sing-box.rb" "$SING_BOX_SOURCE_DIR"
    fi
    export SING_BOX_SOURCE_DIR
fi
/bin/bash "$root/scripts/check-kernel.sh" "$prefix/bin/sing-box"
# 临时目录仅当前用户可访问，分发包内的 App 需要对安装机器上的使用者可读。
umask 022
app="$stage/Wayloom.app"
bundle="$app/Contents"
mkdir -p "$bundle"/{MacOS,Resources,Helpers}
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$root=/src/wayloom --remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$HOME=/build" \
    cargo build --locked --release --target aarch64-apple-darwin -p wayloom
cp packaging/macos/info.plist "$bundle/Info.plist"
mkdir "$stage/Wayloom.iconset" "$stage/menubar"
xcrun swift -module-cache-path "$CLANG_MODULE_CACHE_PATH" scripts/package/icon.swift "$stage/Wayloom.iconset" "$stage/menubar"
iconutil -c icns "$stage/Wayloom.iconset" -o "$bundle/Resources/Wayloom.icns"
cp "$stage/menubar/"*.png "$bundle/Resources/"
cp "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/wayloom" "$bundle/Helpers/wayloom"
version=$("$bundle/Helpers/wayloom" --version)
plutil -replace CFBundleShortVersionString -string "${version#wayloom }" "$bundle/Info.plist"
install -m 755 "$prefix/bin/sing-box" "$bundle/Helpers/sing-box"
cp "$prefix/LICENSE" "$bundle/Resources/sing-box-license.txt"
mkdir "$bundle/Resources/rule-data"
cp config/sing-box/rules/*.txt "$bundle/Resources/rule-data/"
cp packaging/macos/GPL-3.0.txt "$prefix/.brew/sing-box.rb" "$prefix/sbom.spdx.json" "$bundle/Resources/"
/bin/bash "$root/scripts/package/corplink.sh" "$bundle/Resources/corplink" "$mode"
xcrun --sdk macosx swiftc -O -target arm64-apple-macos14.0 -parse-as-library -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
    -file-prefix-map "$root=/src/wayloom" apps/macos/app/*.swift apps/macos/health/{types,tool,ipcheck}.swift -o "$bundle/MacOS/Wayloom"
# 明文 HTTP 只授权给接收探测网址的独立进程，主 App 继续使用系统默认传输策略。
xcrun --sdk macosx swiftc -O -target arm64-apple-macos14.0 -parse-as-library -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
    -file-prefix-map "$root=/src/wayloom" apps/macos/health/*.swift \
    -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker packaging/macos/health-info.plist \
    -o "$bundle/Helpers/wayloom-health"
python3 "$root/scripts/package/bundle.py" "$bundle" "$mode" "$stage"
for bin in "$bundle"/Helpers/*; do
    id=${bin##*/}
    # 控制程序沿用旧签名标识，以便访问既有钥匙串项目。
    if [[ $id == wayloom ]]; then id=local-proxy; fi
    codesign --force "${sign[@]}" --identifier "io.localproxy.$id" "$bin"
done
# 后台记录的是签名后的两个可执行文件。界面只需比较这个随 App 签名的值。
helper_hash=$(/usr/bin/shasum -a 256 < "$bundle/Helpers/wayloom")
kernel_hash=$(/usr/bin/shasum -a 256 < "$bundle/Helpers/sing-box")
plutil -insert WayloomTUNBuild -string "${helper_hash%% *} ${kernel_hash%% *}" "$bundle/Info.plist"
for bin in "$bundle"/Resources/corplink/bin/{colima,limactl,docker,docker-compose}; do
    # limactl 用原有的 virtualization entitlement 调用 macOS Virtualization.framework。
    codesign --force "${sign[@]}" --preserve-metadata=entitlements --identifier "io.localproxy.${bin##*/}" "$bin"
done
codesign --force "${sign[@]}" "$app"
codesign --verify --strict --deep "$app"
if [[ $mode == app ]]; then
    output="$LOCAL_PROXY_WORK_DIR/Wayloom.app"
    if [[ -e $output ]]; then mv "$output" "$stage/previous.app"; fi
    mv "$app" "$output"
    echo "$output"
    exit
fi
mkdir "$stage/payload"
name=wayloom-arm64-local.dmg
out="$LOCAL_PROXY_WORK_DIR"
if [[ $mode == dmg ]]; then
    name=wayloom-arm64.dmg
    out="$root/dist"
    mv "$stage/sing-box-source.tar.gz" "$stage/payload/"
fi
mv "$app" "$stage/payload/"
ln -s /Applications "$stage/payload/Applications"
dmg="$stage/$name"
hdiutil create -quiet -format UDZO -volname Wayloom -srcfolder "$stage/payload" "$dmg"
codesign --force "${sign[@]}" --identifier io.localproxy.dmg "$dmg"
codesign --verify --strict "$dmg"
hdiutil verify -quiet "$dmg"
mkdir -p "$out"
mv "$dmg" "$out/$name"
echo "$out/$name"
