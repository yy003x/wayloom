#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/colima.sh"
require_tool colima
require_tool jq

# 如果已有 Homebrew 登录服务，只停止本次运行，保留用户的登录启动设置。
if launchctl print "gui/$(id -u)/homebrew.mxcl.colima" >/dev/null 2>&1; then
    brew=$(command -v brew || echo /opt/homebrew/bin/brew)
    loaded=$("$brew" services info colima --json | jq -r '.[0].loaded // false')
    if [[ "$loaded" == true ]]; then
        "$brew" services kill colima
    fi
fi
state=$(profile_state)
case "$state" in
    Absent|Stopped) echo 'Colima default 已停止或尚未创建。' ;;
    *) colima stop --profile default ;;
esac
