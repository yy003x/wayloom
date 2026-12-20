#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/dev-env.sh
test_updates() (
    dir=$(mktemp -d "$TMPDIR/update-tests.XXXXXX")
    sparkle=$(/bin/bash scripts/package/sparkle.sh)
    trap 'rm -rf "$dir"' EXIT
    DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}" \
        xcrun --sdk macosx swiftc -F "$sparkle" -framework Sparkle -Xlinker -rpath -Xlinker "$sparkle" \
        -module-cache-path "$CLANG_MODULE_CACHE_PATH" apps/macos/ui/{tunservicestatus,updates}.swift apps/macos/updates/updatechecker.swift apps/macos/health/tool.swift \
        tests/update_checks.swift -o "$dir/check-updates"
    "$dir/check-updates"
)
test_exit_ip() (
    dir=$(mktemp -d "$TMPDIR/exit-ip-tests.XXXXXX")
    trap 'rm -rf "$dir"' EXIT
    DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}" \
    xcrun --sdk macosx swiftc -module-cache-path "$CLANG_MODULE_CACHE_PATH" apps/macos/health/{types,tool,ipcheck}.swift \
        tests/exit_ip.swift -o "$dir/check-exit-ip"
    "$dir/check-exit-ip"
)
case ${1:-} in
    updates) test_updates; exit ;;
    tun) exec /bin/bash tests/tun-service.sh ;;
    images) exec /bin/bash tests/images.sh ;;
    live) exec /bin/bash tests/lifecycle.sh --live ;;
    '') exec /bin/bash scripts/help.sh test ;;
    all) ;;
    *) echo '未知测试子命令，请运行 make test 查看用法。' >&2; exit 2 ;;
esac

source scripts/package/inputs.sh
inputs=$(mktemp -d "$TMPDIR/test-downloads.XXXXXX")
trap 'rm -rf "$inputs"' EXIT
pin_build_downloads "$inputs" test
python3 tests/dev-storage.py
test_updates
test_exit_ip
/bin/bash tests/tun-service.sh
cargo test --workspace --locked
/bin/bash tests/lifecycle.sh
/bin/bash scripts/corplink/build.sh unit
/bin/bash scripts/corplink/build.sh recovery
/bin/bash tests/recovery.sh
/bin/bash tests/images.sh
