#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
/bin/bash "$root/scripts/corplink/service.sh" init
opened=0
for ((i=0; i<240; i++)); do
    state=$(auth_state) || state=connecting
    case $state in
        ready) echo '飞连授权完成，代理在后台运行。'; exit 0 ;;
        pending)
            if (( !opened )); then
                echo "请在浏览器完成飞书授权：$auth_url/"
                open "$auth_url/" || echo '请手动打开上面的本地地址。' >&2
                opened=1
            fi ;;
        failed) fail '登录需要人工处理，请执行 make corplink logs。' ;;
    esac
    sleep 1
done
fail '等待授权超时，可再次执行 make corplink auth。'
