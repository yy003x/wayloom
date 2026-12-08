#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
source scripts/dev-env.sh
if [[ ${1:-} == --live ]]; then
    source scripts/corplink/common.sh
    desired || fail '本机代理未启用。'
    launchctl print "gui/$(id -u)/local-proxy.corplink" >/dev/null || fail '请先安装登录守护。'
    /bin/bash scripts/corplink/check.sh check
    id=$(managed_id)
    [[ -n $id ]] || fail '本项目容器不存在。'
    echo '正在停止本项目容器，验证登录守护能否恢复代理。'
    # 模拟单独丢失容器进程，保留用户此前记录的运行意图。
    dc stop "$id" >/dev/null
    for ((i=0; i<150; i++)); do
        if [[ $(auth_state || :) == ready ]] && /bin/bash scripts/corplink/check.sh check; then
            echo '本机容器已由守护任务恢复，目标 URL 可访问。'
            exit 0
        fi
        sleep 1
    done
    fail '150 秒内本机守护未恢复目标访问。'
fi
for f in scripts/*.sh scripts/corplink/*.sh tests/*.sh; do /bin/bash -n "$f"; done
plutil -lint launchd/local-proxy.corplink.plist
jq -e '.force_protocol=="tcp" and .route_mode=="split" and .platform=="lark"' config/corplink.example.json >/dev/null
sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox"' EXIT
export CORPLINK_DATA_DIR="$sandbox/config" CORPLINK_STATE_DIR="$sandbox/state"
# 从旧运行目录导入一次。清除缓存后，守护与显式镜像选择仍可用。
mkdir "$sandbox/old-control"
touch "$sandbox/old-control/enabled" "$sandbox/old-control/colima-paused" "$sandbox/old-control/service.lock"
echo 'manual sha256:previous' >"$sandbox/old-control/image-selection"
/bin/bash scripts/corplink/storage.sh "$sandbox/old-control" "$sandbox/saved-control"
rm -r "$sandbox/old-control"
[[ -f $sandbox/saved-control/enabled && -f $sandbox/saved-control/colima-paused &&
    $(cat "$sandbox/saved-control/image-selection") == 'manual sha256:previous' ]]
/bin/bash -eu <<'CHECK_INTENT'
    source scripts/corplink/common.sh
    if desired; then exit 1; fi
    mkdir -p "$control"
    touch "$control/enabled"
    desired
    touch "$control/colima-paused"
    if desired; then exit 1; fi
    rm -f "$control/enabled" "$control/colima-paused"
    /bin/bash scripts/corplink/watchdog.sh recover
    test ! -e "$control/enabled"
CHECK_INTENT
# 解析部署文件，检查端口仅对回环地址开放，容器故障由 Docker 恢复。
source scripts/corplink/common.sh
compose config --format json | jq -e '.services.corplink |
    .restart=="unless-stopped" and .read_only and
    ([.ports[] | [.host_ip,.published]] | sort) == [["127.0.0.1","1080"],["127.0.0.1","18080"]] and
    (.cap_add|index("NET_ADMIN")!=null)' >/dev/null
echo '部署配置、守护启停意图和暂停状态检查通过。'
