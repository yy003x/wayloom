#!/bin/bash
# 固定 Sequoia 构建的 Homebrew bottle，使构建机的系统版本不影响用户最低系统要求。
set -euo pipefail
case "$1" in
  sing-box) version=1.14.8; sum=695d58b7de72f1817f8967d4d5a3d821683af7f48615e295c3ccf0f1d1a504a5 ;;
  colima) version=0.10.3; sum=56ea218ab2b408e940c4d690a547c082b5be3cd3cf581ddbfe0f3a0166434ae1 ;;
  docker) version=29.10.1; sum=693029c407a07cb708b1f886cdb058e8b322b27ba789c4e08aad25f373fa57f9 ;;
  docker-compose) version=5.8.1; sum=bd97ac3447b1125a0dfa92d109a92a387d3d5ad9a499c3741c78a6da51ab067a ;;
  lima) version=2.3.0; sum=c50b922d11d6d9b3ca799bca38f185600c9d6c662ad3516e15759f4514e2789a ;;
  *) exit 2 ;;
esac
name=$1
archive="$LOCAL_PROXY_WORK_DIR/$name-$sum.tar.gz"
tmp=$(mktemp -d "$TMPDIR/bottle.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
verify() { [[ $(shasum -a 256 <"$1" | awk '{print $1}') == "$sum" ]]; }
if [[ ! -f $archive ]] || ! verify "$archive"; then
  repo="homebrew/core/$name"
  token=$(curl -qfsS --retry 2 "https://ghcr.io/token?service=ghcr.io&scope=repository:$repo:pull" | /usr/bin/plutil -extract token raw -o - -)
  curl -qfLsS --retry 2 --proto '=https' --proto-redir '=https' -H "Authorization: Bearer $token" \
    "https://ghcr.io/v2/$repo/blobs/sha256:$sum" -o "$tmp/archive"
  verify "$tmp/archive" || { echo "$name 的发行包摘要不符" >&2; exit 1; }
  mv -f "$tmp/archive" "$archive"
fi
mkdir -p "$2"
tar -xzf "$archive" -C "$2"
printf '%s\n' "$2/$name/$version"
