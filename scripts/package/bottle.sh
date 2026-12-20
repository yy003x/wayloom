#!/bin/bash
# 固定 Sequoia 构建的 Homebrew bottle，使构建机的系统版本不影响用户最低系统要求。
set -euo pipefail
source "$(dirname "$0")/inputs.sh"
read -r version sum < <(bottle_info "$1") || exit 2
name=$1
tmp=$(mktemp -d "$TMPDIR/bottle.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
download_bottle() {
  repo="homebrew/core/$name"
  token=$(curl -qfsS --retry 2 "https://ghcr.io/token?service=ghcr.io&scope=repository:$repo:pull" | /usr/bin/plutil -extract token raw -o - -) || return 1
  curl -qfLsS --retry 2 --proto '=https' --proto-redir '=https' -H "Authorization: Bearer $token" \
    "https://ghcr.io/v2/$repo/blobs/sha256:$sum" -o "$1"
}
archive="$tmp/$name.tar.gz"
packaging_archive "$sum" "$archive" download_bottle
mkdir -p "$2"
tar -xzf "$archive" -C "$2"
printf '%s\n' "$2/$name/$version"
