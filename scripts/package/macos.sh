#!/bin/bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
source "$root/scripts/dev-env.sh"
source "$root/scripts/package/signing.sh"
fail() { echo "$*" >&2; exit 1; }
[[ $(uname -sm) == 'Darwin arm64' ]] || fail 'macOS 打包需要 Apple Silicon Mac。'
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
mode=${1:-app}
case ${WAYLOOM_SHARED_DESKTOP-1} in
    1) shared_desktop=1; echo '桌面界面：React' ;;
    0) shared_desktop=0; echo '桌面界面：SwiftUI' ;;
    *) fail 'WAYLOOM_SHARED_DESKTOP 只接受 1（React）或 0（SwiftUI）。' ;;
esac
release_dir=${WAYLOOM_RELEASE_DIR:-"$HOME/.wayloom/release"}
prepare_signing "$mode" "$root/packaging/macos/local-signing.sha1" "$release_dir"
stage=$(mktemp -d "$TMPDIR/package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
source "$root/scripts/package/inputs.sh"
pin_build_downloads "$stage/downloads" app
prefix=$(/bin/bash scripts/package/bottle.sh sing-box "$stage/bottles")
if [[ $mode == zip ]]; then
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
mkdir -p "$bundle"/{MacOS,Resources,Helpers,Library/LaunchDaemons}
cp launchd/io.wayloom.*.plist "$bundle/Library/LaunchDaemons/"
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$root=/src/wayloom --remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$HOME=/build" \
    cargo build --locked --release --target aarch64-apple-darwin -p wayloom
cp packaging/macos/info.plist "$bundle/Info.plist"
mkdir "$stage/Wayloom.iconset"
xcrun swift -module-cache-path "$CLANG_MODULE_CACHE_PATH" scripts/package/icon.swift "$stage/Wayloom.iconset"
iconutil -c icns "$stage/Wayloom.iconset" -o "$bundle/Resources/Wayloom.icns"
cp apps/desktop/assets/tray/*.png "$bundle/Resources/"
cp "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/wayloom" "$bundle/Helpers/wayloom"
version=$("$bundle/Helpers/wayloom" --version)
plutil -replace CFBundleShortVersionString -string "${version#wayloom }" "$bundle/Info.plist"
install -m 755 "$prefix/bin/sing-box" "$bundle/Helpers/sing-box"
cp "$prefix/LICENSE" "$bundle/Resources/sing-box-license.txt"
mkdir "$bundle/Resources/rule-data"
cp config/sing-box/rules/*.txt "$bundle/Resources/rule-data/"
cp packaging/macos/GPL-3.0.txt "$prefix/.brew/sing-box.rb" "$prefix/sbom.spdx.json" "$bundle/Resources/"
/bin/bash "$root/scripts/package/corplink.sh" "$bundle/Resources/corplink"
sparkle=$(/bin/bash "$root/scripts/package/sparkle.sh")
mkdir "$bundle/Frameworks"
if [[ $shared_desktop == 1 ]]; then
    /bin/bash scripts/package/shared-host.sh "$bundle/MacOS/Wayloom"
    cp apps/desktop/frontend/packages/{MZ-GUI,Bootstrap-Icons}-LICENSE "$bundle/Resources/"
    xcrun --sdk macosx swiftc -O -target arm64-apple-macos15.0 -emit-library -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
        -F "$sparkle" -framework Sparkle -Xlinker -rpath -Xlinker '@loader_path' \
        -Xlinker -install_name -Xlinker '@rpath/libWayloomUpdates.dylib' \
        -file-prefix-map "$root=/src/wayloom" apps/macos/updates/{updatechecker,bridge}.swift \
        -o "$bundle/Frameworks/libWayloomUpdates.dylib"
else
    xcrun clang -mmacosx-version-min=14.0 -c apps/desktop/backend/services_darwin.m -o "$stage/services.o"
    xcrun --sdk macosx swiftc -O -target arm64-apple-macos14.0 -parse-as-library -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
        -import-objc-header apps/desktop/backend/services_darwin.h "$stage/services.o" -framework ServiceManagement \
        -F "$sparkle" -framework Sparkle -Xlinker -rpath -Xlinker '@executable_path/../Frameworks' \
        -file-prefix-map "$root=/src/wayloom" apps/macos/ui/*.swift apps/macos/updates/updatechecker.swift apps/macos/health/{types,tool,ipcheck}.swift -o "$bundle/MacOS/Wayloom"
fi
xcrun --sdk macosx swiftc -O -target arm64-apple-macos14.0 -parse-as-library -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
    -file-prefix-map "$root=/src/wayloom" apps/macos/health/{types,tool,probe}.swift \
    -o "$bundle/Helpers/wayloom-health"
python3 "$root/scripts/package/bundle.py" "$bundle" "$mode"
ditto "$sparkle/Sparkle.framework" "$bundle/Frameworks/Sparkle.framework"
cp "$sparkle/LICENSE" "$bundle/Resources/Sparkle-LICENSE"
sign_app "$app" "$stage"
if [[ $mode == app ]]; then
    output="$LOCAL_PROXY_WORK_DIR/Wayloom.app"
    if [[ -e $output ]]; then mv "$output" "$stage/previous.app"; fi
    mv "$app" "$output"
    echo "$output"
    exit
fi
out=${WAYLOOM_DIST_DIR:-"$WAYLOOM_DEV_ROOT/dist"}
name=wayloom-arm64.zip
mkdir "$stage/feed"
ditto -c -k --sequesterRsrc --keepParent --noqtn "$app" "$stage/feed/$name"
key="$release_dir/ed25519.key"
feed_url=$(plutil -extract SUFeedURL raw "$app/Contents/Info.plist")
"$sparkle/bin/generate_appcast" --ed-key-file "$key" --maximum-deltas 0 \
    --download-url-prefix "${feed_url%/stable/appcast.xml}/${version#wayloom }/" "$stage/feed"
"$sparkle/bin/sign_update" --verify --ed-key-file "$key" "$stage/feed/appcast.xml"
mkdir -p "$out"
mv "$stage/feed/$name" "$out/$name"
mv "$stage/feed/appcast.xml" "$out/appcast.xml"
echo "$out/$name"
