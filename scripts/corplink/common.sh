#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
export CORPLINK_DATA_DIR="${CORPLINK_DATA_DIR:-$HOME/.config/wayloom/corplink}"
control="${CORPLINK_STATE_DIR:-$HOME/.cache/wayloom/corplink}"
settings="${CORPLINK_STATE_DIR:-$HOME/.config/wayloom/corplink-state}"
name=local-proxy-corplink
auth_url=http://127.0.0.1:18080
umask 077

fail() { echo "$*" >&2; exit 1; }
docker_context=colima
dc() { docker --context "$docker_context" "$@"; }
compose_file() {
    local file=$1
    shift
    if [[ -x $root/bin/docker-compose ]]; then
        DOCKER_CONTEXT="$docker_context" "$root/bin/docker-compose" -f "$file" "$@"
    elif dc compose version >/dev/null 2>&1; then
        dc compose -f "$file" "$@"
    else
        DOCKER_CONTEXT="$docker_context" docker-compose -f "$file" "$@"
    fi
}
compose() (
    if [[ -f $settings/probe-urls ]]; then
        CORPLINK_PROBES=$(cat "$settings/probe-urls")
        export CORPLINK_PROBES
    fi
    compose_file "$root/compose.yaml" "$@"
)
locked() {
    mkdir -p "$control" "$settings"
    /usr/bin/lockf -k "$settings/service.lock" /bin/bash "$@"
}
auth_state() { curl --disable --noproxy '*' -fsS --connect-timeout 1 --max-time 2 "$auth_url/auth-status" 2>/dev/null; }
desired() { [[ -f $settings/enabled && ! -f $settings/colima-paused ]]; }
managed_id() {
    dc ps -aq --filter "name=^/${name}$" --filter label=com.docker.compose.project=local-proxy --filter label=com.docker.compose.service=corplink
}
stop_managed_if_running() {
    local id running
    id=$(managed_id) || return
    if [[ -n $id ]]; then
        running=$(dc inspect -f '{{.State.Running}}' "$id") || return
        if [[ $running == true ]]; then dc stop "$id" >/dev/null; fi
    fi
}

company_files() {
    local operation=$1 company=$2 key slot active saved src dst tmp
    key=$(printf '%s' "$company" | /usr/bin/shasum -a 256) || return
    slot="$settings/companies/${key%% *}"
    for active in "$settings/probe-urls" "$CORPLINK_DATA_DIR/control-ca.pem"; do
        saved="$slot/${active##*/}"
        if [[ $operation == store ]]; then src=$active; dst=$saved; else src=$saved; dst=$active; fi
        [[ -e $src || -L $src ]] || continue
        [[ -f $src && ! -d $dst ]] || fail "企业设置文件无效：$src"
        # 恢复中断时优先保留用户已为当前企业重新填写的内容。
        if [[ $operation == restore && -f $dst ]]; then rm -f "$src" || return; continue; fi
        mkdir -p "${dst%/*}" || return
        tmp=$(mktemp "${dst%/*}/.company-file.XXXXXX") || return
        if ! cat "$src" >"$tmp" || ! mv -f "$tmp" "$dst"; then
            rm -f "$tmp"
            return 1
        fi
        rm -f "$src" || return
    done
}

# 只继承本机监听、分流和传输偏好。设备身份、租户服务地址和登录态由新企业重新签发。
configure_company() (
    local company=$1 operation=${2:-init} conf="$CORPLINK_DATA_DIR/config.json" stage interface cookie previous=''
    [[ $company =~ [^[:space:]] && ! $company =~ [[:cntrl:]] ]] || fail '请输入一行飞连企业识别码。'
    stage=$(mktemp -d "$CORPLINK_DATA_DIR/.company.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    if [[ -f $conf ]]; then
        previous=$(jq -er '.company_name' "$conf")
        jq --slurpfile defaults "$root/config/corplink.example.json" --arg company "$company" '
            ["interface_name", "device_name", "socks5_listen", "socks5_username", "socks5_password",
             "route_mode", "force_protocol", "vpn_select_strategy", "vpn_additional_routes",
             "vpn_additional_domains", "vpn_allowed_routes", "vpn_disallowed_routes"] as $local |
            $defaults[0] + with_entries(select(.value != null and (.key as $k | $local | index($k) != null)))
            + {company_name:$company}' "$conf" >"$stage/config.json"
    else
        jq --arg company "$company" '.company_name=$company' "$root/config/corplink.example.json" >"$stage/config.json"
    fi
    interface=$(jq -er '.interface_name | if . == null or . == "" then "corplink" else . end' "$stage/config.json")
    [[ $interface != */* ]] || fail '飞连接口名称无效。'
    cookie="$CORPLINK_DATA_DIR/${interface}_cookies.json"
    [[ ! -e $cookie || -f $cookie ]] || fail '飞连会话文件无效。'
    if [[ $operation == reconfigure ]]; then stop_managed_if_running || exit 1; fi
    # 先移走旧企业的探测地址和受信 CA。即使进程此时退出，新配置也不可能加载旧企业的文件。
    if [[ -f $conf && $previous != "$company" ]]; then company_files store "$previous" || exit 1; fi
    # 先使旧会话失效，再原子切换企业，避免重新启动时向新企业发送旧 cookie。
    if [[ -e $cookie ]]; then
        mv "$cookie" "$stage/cookie"
    fi
    if ! mv "$stage/config.json" "$conf"; then
        if [[ -f $stage/cookie ]] && ! mv "$stage/cookie" "$cookie"; then
            trap - EXIT
            fail "企业配置未切换，原会话备份保留于 $stage。"
        fi
        fail '无法保存飞连企业配置。'
    fi
    company_files restore "$company"
)
