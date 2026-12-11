#!/bin/bash
# 固定 macOS 构建依赖和摘要，发行、签发更新清单与测试共用同一工具版本。
set -euo pipefail
version=2.10.1
expected=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
dir="$LOCAL_PROXY_WORK_DIR/sparkle-$version"
archive="$LOCAL_PROXY_WORK_DIR/Sparkle-$version.tar.xz"
if [[ ! -x $dir/bin/generate_appcast || ! -f $dir/.verified-$expected ]]; then
    stage=$(mktemp -d "$TMPDIR/sparkle.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    if [[ ! -f $archive || $(shasum -a 256 < "$archive" | cut -d ' ' -f1) != "$expected" ]]; then
        curl -qfLsS --retry 2 --proto '=https' --proto-redir '=https' \
            "https://github.com/sparkle-project/Sparkle/releases/download/$version/Sparkle-$version.tar.xz" -o "$stage/archive"
        [[ $(shasum -a 256 < "$stage/archive" | cut -d ' ' -f1) == "$expected" ]] || { echo 'Sparkle 摘要不匹配' >&2; exit 1; }
        mv "$stage/archive" "$archive"
    fi
    mkdir -p "$dir"
    tar -xf "$archive" -C "$dir"
    touch "$dir/.verified-$expected"
fi
printf '%s\n' "$dir"
