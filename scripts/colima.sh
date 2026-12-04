#!/bin/bash
# 只操作 default 实例；Docker 命令在调用处显式指定 colima context。
require_tool() {
    command -v "$1" >/dev/null || { echo "缺少 $1，请先运行 make deps。" >&2; return 1; }
}

profile_state() {
    colima list --json | jq -rs 'map(select(.name == "default")) | .[0].status // "Absent"'
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
    source "$(dirname "$0")/corplink/common.sh"
    if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
    case "$2" in
        start) /bin/bash "$root/scripts/colima-start.sh"; rm -f "$control/colima-paused" ;;
        stop)
            touch "$control/colima-paused"
            if [[ $(profile_state) == Running ]]; then stop_managed_if_running; fi
            /bin/bash "$root/scripts/colima-stop.sh" ;;
        *) fail '用法：make colima start 或 make colima stop' ;;
    esac
fi

