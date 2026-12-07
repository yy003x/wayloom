#!/bin/bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
source "$root/scripts/sing-box-cli.sh"
if [[ ${LOCAL_PROXY_PROFILE_FILE+x} && ${2:-} != apply ]]; then
    echo 'FILE 仅用于 make sing-box apply FILE=配置文件。' >&2
    exit 2
fi
select_proxy_cli run
if [[ ${1:-} == sing-box && ${2:-} == start ]]; then
    version=$("$cli" --version) || { echo '无法确认启动行为，请更新 Wayloom App。' >&2; exit 1; }
    if ! supports_saved_start "$version"; then
        echo '请先更新到 Wayloom 1.1.0 或以上，再按已保存的 TUN 和系统代理设置启动。' >&2
        exit 1
    fi
fi
if [[ ${1:-} == sing-box && ${2:-} == password ]]; then
    [[ -n ${NODE:-} ]] || { echo '用法：make sing-box password NODE=节点名' >&2; exit 1; }
    account=$("$cli" credential-account "$NODE")
    IFS= read -rs -p '输入节点密码或 UUID：' credential
    printf '\n' >&2
    printf '%s' "$credential" | "$cli" credential-save "$NODE" "$account"
    exit
fi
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
    case "$LOCAL_PROXY_PROFILE_FILE" in
        *.yaml|*.yml|*.YAML|*.YML) exec "$cli" sing-box import-file < "$LOCAL_PROXY_PROFILE_FILE" ;;
        *) exec "$cli" sing-box update < "$LOCAL_PROXY_PROFILE_FILE" ;;
    esac
fi
exec "$cli" "$@"
