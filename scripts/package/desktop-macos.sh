#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
source scripts/dev-env.sh
stage=$(mktemp -d "$LOCAL_PROXY_WORK_DIR/desktop.XXXXXX")
trap 'rm -rf "$stage"' EXIT
source "$root/scripts/package/inputs.sh"
pin_build_downloads "$stage/downloads" corplink
app="$stage/Wayloom Desktop.app"
bundle="$app/Contents"
mkdir -p "$bundle"/{MacOS,Helpers,Resources,Library/LaunchDaemons}
cp launchd/io.wayloom.*.plist "$bundle/Library/LaunchDaemons/"
kernel=$(command -v sing-box)
bash scripts/check-kernel.sh "$kernel"
install -m 755 "$kernel" "$bundle/Helpers/sing-box"
cargo build --locked -p wayloom
install -m 755 "$CARGO_TARGET_DIR/debug/wayloom" "$bundle/Helpers/wayloom"
bash scripts/package/shared-host.sh "$bundle/MacOS/WayloomDesktop" development
cp apps/desktop/frontend/packages/{MZ-GUI,Bootstrap-Icons}-LICENSE "$bundle/Resources/"
xcrun --sdk macosx swiftc -O -target arm64-apple-macos15.0 -parse-as-library -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
    apps/macos/health/{types,tool,probe}.swift -o "$bundle/Helpers/wayloom-health"
bash scripts/package/corplink.sh "$bundle/Resources/corplink"
version=$("$bundle/Helpers/wayloom" --version)
build=$(plutil -extract CFBundleVersion raw -o - packaging/macos/info.plist)
plist="$bundle/Info.plist"
plutil -create xml1 "$plist"
plutil -insert CFBundleExecutable -string WayloomDesktop "$plist"
plutil -insert CFBundleIdentifier -string io.localproxy.shared-desktop "$plist"
plutil -insert CFBundleName -string "Wayloom Desktop" "$plist"
plutil -insert CFBundlePackageType -string APPL "$plist"
plutil -insert CFBundleShortVersionString -string "${version#wayloom }" "$plist"
plutil -insert CFBundleVersion -string "$build" "$plist"
plutil -insert LSMinimumSystemVersion -string 15.0 "$plist"
helper_hash=$(/usr/bin/shasum -a 256 < "$bundle/Helpers/wayloom")
kernel_hash=$(/usr/bin/shasum -a 256 < "$bundle/Helpers/sing-box")
plutil -insert WayloomTUNBuild -string "${helper_hash%% *} ${kernel_hash%% *}" "$plist"
codesign --force --sign - "$app"
output="$LOCAL_PROXY_WORK_DIR/Wayloom Desktop.app"
if [[ -e "$output" ]]; then mv "$output" "$stage/previous.app"; fi
if ! mv "$app" "$output"; then
    if [[ -e "$stage/previous.app" ]]; then mv "$stage/previous.app" "$output"; fi
    exit 1
fi
echo "$output"
