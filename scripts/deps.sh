#!/bin/bash
set -euo pipefail

if ! command -v brew >/dev/null; then
    echo '未找到 Homebrew。请按 https://brew.sh 安装并配置 PATH，再执行 make deps。' >&2
    exit 1
fi

missing=()
for tool in colima docker docker-compose docker-buildx jq sing-box; do
    if ! command -v "$tool" >/dev/null && [[ ! -x "$(brew --prefix)/lib/docker/cli-plugins/$tool" ]]; then
        missing+=("$tool")
    fi
done
if ! command -v cargo >/dev/null || ! command -v rustc >/dev/null; then
    missing+=(rust)
fi
if (( ${#missing[@]} )); then
    brew install "${missing[@]}"
fi
/bin/bash "$(dirname "$0")/check-kernel.sh" "$(brew --prefix sing-box)/bin/sing-box"
source "$(dirname "$0")/corplink/environment.sh"
use_colima_environment
colima version | sed '/^git commit:/d'
docker --version
sing-box version | sed '/^Tags:/d'
cargo --version
jq --version
