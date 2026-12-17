#!/bin/bash
# 准备与固定 sing-box bottle 完全对应的公开源码材料。
set -euo pipefail
source "$(dirname "$0")/../dev-env.sh"
formula=$1
out=$2
[[ $out == /* ]] || out="$PWD/$out"
stage=$(mktemp -d "$TMPDIR/sing-box-source.XXXXXX")
trap 'rm -rf "$stage"' EXIT
cp "$formula" "$stage/sing-box.rb"
cd "$stage"
url=https://codeload.github.com/SagerNet/sing-box/tar.gz/refs/tags/v1.14.8
patch=https://raw.githubusercontent.com/Homebrew/homebrew-core/ca80fefb59e0f3218196e3cbefa2991bea01f34e/Patches/sing-box/cronet-go.diff
curl -qfLsS --proto '=https' --proto-redir '=https' --retry 2 "$url" -o v1.14.8.tar.gz
curl -qfLsS --proto '=https' --proto-redir '=https' --retry 2 "$patch" -o cronet-go.diff
shasum -a 256 -c <<'DIGESTS'
2c1efd493507fa6d6b5b42474d646d74fcb6b90462b1ffa0a5785b173a1976da  sing-box.rb
253d963ad2a3faca734a0fdb83eaa4fcb56b904617f2da40a52a1b05123a03b2  v1.14.8.tar.gz
591c2c98a79346968dc9666112fb3ebeeeb351f2f6db188e82290f8b16cf13bf  cronet-go.diff
DIGESTS
mkdir -p "$out/Patches/sing-box"
install -m 644 sing-box.rb v1.14.8.tar.gz "$out/"
install -m 644 cronet-go.diff "$out/Patches/sing-box/"
