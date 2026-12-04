#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
source "$root/scripts/colima.sh"
# 从 Finder 启动也能找到随包工具。其他已有 Colima 配置仍可使用本机的可选组件。
if [[ -d $root/bin ]]; then
    export PATH="$root/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-/usr/bin}"
fi

if [[ ${1:-} == status ]]; then
    vm=$(profile_state)
    container=stopped
    auth=
    if [[ $vm == Running ]]; then
        id=$(managed_id)
        if [[ -n $id ]]; then
            container=$(dc inspect --format '{{.State.Status}}' "$id")
            if [[ $container == running ]]; then auth=$(auth_state) || auth=connecting; fi
        fi
    fi
    configured=false
    if [[ -f $CORPLINK_DATA_DIR/config.json ]]; then configured=true; fi
    jq -cn --arg vm "$vm" --arg container "$container" --arg auth "$auth" \
        --argjson configured "$configured" '{vm:$vm,container:$container,auth:$auth,configured:$configured}'
    exit
fi

if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
case "${2:-}" in
    start|init)
        /bin/bash "$root/scripts/colima-start.sh" </dev/null
        rm -f "$control/colima-paused"
        exec /bin/bash "$root/scripts/corplink/service.sh" --locked "$2"
        ;;
    stop)
        /bin/bash "$root/scripts/corplink/service.sh" --locked stop
        if [[ $(profile_state) == Running ]]; then
            running=$(dc ps --format '{{.Names}}')
            if [[ -n $running ]]; then
                echo '飞连已停止。Colima 仍有其他容器运行，已保留虚拟机。'
                exit 0
            fi
        fi
        touch "$control/colima-paused"
        exec /bin/bash "$root/scripts/colima-stop.sh"
        ;;
    *) fail '飞连运行环境支持 status、start、init 和 stop。' ;;
esac
