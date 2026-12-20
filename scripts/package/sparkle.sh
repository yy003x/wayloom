#!/bin/bash
# 固定 macOS 构建依赖和摘要，发行、签发更新清单与测试共用同一工具版本。
set -euo pipefail
source "$(dirname "$0")/inputs.sh"
version=$sparkle_version
expected=$sparkle_digest
dir="$LOCAL_PROXY_WORK_DIR/sparkle-$version"
if [[ ! -x $dir/bin/generate_appcast || ! -f $dir/.verified-$expected ]]; then
    stage=$(mktemp -d "$TMPDIR/sparkle.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    archive="$stage/Sparkle-$version.tar.xz"
    packaging_archive "$expected" "$archive" curl -qfLsS --retry 2 --proto '=https' --proto-redir '=https' \
        "https://github.com/sparkle-project/Sparkle/releases/download/$version/Sparkle-$version.tar.xz" -o
    mkdir -p "$dir"
    tar -xf "$archive" -C "$dir"
    touch "$dir/.verified-$expected"
fi
printf '%s\n' "$dir"
