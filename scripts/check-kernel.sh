#!/bin/bash
set -euo pipefail

# 检查实际使用的二进制，也允许带有对应能力的发行版回移补丁。
if ! "$1" check -c /dev/stdin <<'JSON'
{"dns":{"servers":[{"type":"local","tag":"uplink","prefer_go":true}],"rules":[
  {"action":"evaluate","server":"uplink","timeout":"250ms"},
  {"match_response":true,"ip_cidr":["127.0.0.0/8"],"action":"respond"}
]}}
JSON
then
    echo 'Wayloom 需要支持 prefer_go 和 DNS 应答探测（evaluate、match_response、respond、timeout）的 sing-box 1.14 或兼容版本。' >&2
    exit 1
fi
