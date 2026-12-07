#!/bin/bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
source "$root/scripts/sing-box-cli.sh"
if [[ ${LOCAL_PROXY_PROFILE_FILE+x} && ${2:-} != apply ]]; then
    echo 'FILE 仅用于 make sing-box apply FILE=配置文件。' >&2
    exit 2
fi
if [[ ${1:-} == sing-box && ${2:-} == password ]]; then
    [[ -n ${NODE:-} ]] || { echo '用法：make sing-box password NODE=节点名' >&2; exit 1; }
    exec /usr/bin/security add-generic-password -U -s local-proxy.socks -a "$NODE" -w
fi
select_proxy_cli run
if [[ $1 == sing-box && ( ${2:-} == latency-test || ${2:-} == speed-test ) ]]; then
    args=("$2" "${NODE:-direct}")
    if [[ -n ${CORPLINK_CHECK_URL:-} ]]; then
        if [[ $2 == latency-test ]]; then args+=(--url); else args+=(--config-url); fi
        args+=("$CORPLINK_CHECK_URL")
    fi
    exec "$cli" "${args[@]}"
fi
if [[ $1 == doctor || ( $1 == sing-box && ${2:-} == trace ) ]]; then
    exec /usr/bin/python3 scripts/diagnostics.py "${@: -1}" "$cli"
fi
if [[ $1 == sing-box && ${2:-} == apply && -n ${CORPLINK_CHECK_URL:-} ]]; then
    [[ ! ${LOCAL_PROXY_PROFILE_FILE+x} ]] || { echo 'FILE 和 URL 只需指定一项。' >&2; exit 2; }
    exec "$cli" sing-box import-url <<< "$CORPLINK_CHECK_URL"
fi
if [[ $1 == sing-box && ${2:-} == apply && ${LOCAL_PROXY_PROFILE_FILE+x} ]]; then
    [[ -f "$LOCAL_PROXY_PROFILE_FILE" && -r "$LOCAL_PROXY_PROFILE_FILE" ]] || {
        echo "无法读取配置文件：$LOCAL_PROXY_PROFILE_FILE" >&2; exit 1;
    }
    exec "$cli" sing-box update < "$LOCAL_PROXY_PROFILE_FILE"
fi
if [[ $# == 2 && $1 == sing-box && $2 == start ]]; then
    # 已安装的旧 CLI 通过 --tun 才会同时开启本地监听和 TUN。
    exec "$cli" sing-box start --tun
fi
exec "$cli" "$@"
