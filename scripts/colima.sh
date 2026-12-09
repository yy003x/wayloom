#!/bin/bash
# 日常飞连只启停 default 实例，构建脚本可按名称查询自己的实例。
require_tool() {
    command -v "$1" >/dev/null || { echo "缺少 $1，请先运行 make deps。" >&2; return 1; }
}

profile_state() {
    colima list --json | jq -rs --arg profile "${1:-default}" 'map(select(.name == $profile)) | .[0].status // "Absent"'
}

start_colima() {
    local state
    require_tool colima
    require_tool jq
    state=$(profile_state)
    if [[ $state == Running ]]; then
        echo 'Colima default 已运行。'
        return 0
    fi
    require_tool docker
    case "$state" in
        Absent)
            colima start --profile default --activate=false --ssh-config=false --runtime docker \
                --cpus 1 --memory 1 --disk 10 ;;
        Stopped) colima start --profile default --activate=false ;;
        *) echo "Colima default 当前为 $state，请用 colima status 查看。" >&2; return 1 ;;
    esac
    docker --context colima info --format '{{.ServerVersion}}' >/dev/null
    echo 'Colima default 和 Docker 已就绪。'
}

stop_colima() {
    local brew loaded state
    require_tool colima
    require_tool jq
    # 已有 Homebrew 登录服务时只停止本次运行，保留用户的登录启动设置。
    if launchctl print "gui/$(id -u)/homebrew.mxcl.colima" >/dev/null 2>&1; then
        brew=$(command -v brew || echo /opt/homebrew/bin/brew)
        loaded=$("$brew" services info colima --json | jq -r '.[0].loaded // false')
        if [[ $loaded == true ]]; then "$brew" services kill colima; fi
    fi
    state=$(profile_state)
    case "$state" in
        Absent|Stopped) echo 'Colima default 已停止或尚未创建。' ;;
        *) colima stop --profile default ;;
    esac
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
    source "$(dirname "$0")/corplink/common.sh"
    if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
    case "$2" in
        start) start_colima; rm -f "$settings/colima-paused" ;;
        stop)
            touch "$settings/colima-paused"
            if [[ $(profile_state) == Running ]]; then stop_managed_if_running; fi
            stop_colima ;;
        *) fail '用法：make colima start 或 make colima stop' ;;
    esac
fi

