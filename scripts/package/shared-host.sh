#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
output=$1
tags=production
if [[ ${2:-} == development ]]; then tags=; fi
cd "$root"
work=$(mktemp -d "$TMPDIR/shared-desktop.XXXXXX")
trap 'rm -rf "$work"' EXIT
node scripts/package/stage-desktop.mjs "$work/app"
(
    cd -P "$work/app/frontend"
    npm ci --no-audit --no-fund
    npm run build
)
MACOSX_DEPLOYMENT_TARGET=15.0 CGO_CFLAGS="-mmacosx-version-min=15.0" CGO_LDFLAGS="-mmacosx-version-min=15.0" \
    go -C "$work/app" build -tags "$tags" -mod=readonly -trimpath -ldflags="-extldflags=-mmacosx-version-min=15.0" -o "$output" .
