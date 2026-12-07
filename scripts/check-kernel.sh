#!/bin/bash
set -euo pipefail

# 检查实际使用的二进制，也允许带有对应能力的发行版回移补丁。
if ! "$1" check -c /dev/stdin <<'JSON'
{"dns":{"servers":[{"type":"local","tag":"uplink","prefer_go":true}]}}
JSON
then
    echo 'Wayloom 需要支持 local DNS prefer_go 的 sing-box（官方 1.13 或更高版本）。' >&2
    exit 1
fi
