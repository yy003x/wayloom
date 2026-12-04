#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
source "$root/scripts/colima.sh"
vm=$(profile_state)
[[ $vm == Running ]] || fail 'Colima 未运行。'
id=$(managed_id)
case "$1" in
    logs)
        [[ -n $id ]] || fail '新代理容器尚未创建。'
        dc logs --tail 80 "$id" 2>&1 ;;
    check)
        [[ -n $id && $(dc inspect -f '{{.State.Running}}' "$id") == true ]] || fail '飞连代理未运行。'
        url=${CORPLINK_CHECK_URL:-}
        case $url in https://?*|http://?*) ;; *) fail '请指定 URL=https://公司地址/' ;; esac
        # 凭据按 URL 组件编码，仅经标准输入传给 curl。
        proxy_config=$(jq -er '
            (if (.socks5_username // "") == "" then ""
             else ((.socks5_username | @uri) + ":" + ((.socks5_password // "") | @uri) + "@") end)
            | "proxy = \"socks5h://\(.)127.0.0.1:1080\""' "$CORPLINK_DATA_DIR/config.json")
        curl --disable --config - --globoff --noproxy '' \
            --connect-timeout 5 --max-time 20 --silent --show-error --fail -o /dev/null -w 'HTTP %{http_code}\n' -- "$url" <<<"$proxy_config" ;;
esac
