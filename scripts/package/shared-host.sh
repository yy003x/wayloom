#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
output=$1
tags=production
if [[ ${2:-} == development ]]; then tags=; fi
cd "$root"
npm --prefix apps/desktop/frontend ci --no-audit --no-fund
npm --prefix apps/desktop/frontend run build
MACOSX_DEPLOYMENT_TARGET=15.0 CGO_CFLAGS="-mmacosx-version-min=15.0" CGO_LDFLAGS="-mmacosx-version-min=15.0" \
    go -C apps/desktop build -tags "$tags" -mod=readonly -trimpath -ldflags="-extldflags=-mmacosx-version-min=15.0" -o "$output" .
