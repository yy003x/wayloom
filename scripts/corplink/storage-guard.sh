#!/bin/bash
# 登录目录被重新创建时，确认容器仍挂载当前目录。

finish_directory_recovery() {
    local login=$1 identity=$2 current=$3 vm=$4 context=$5 id mount tmp
    case "$vm" in
        Stopped) return 0 ;;
        Running)
            local client=(docker --context "$context")
            id=$("${client[@]}" ps -aq --filter 'name=^/local-proxy-corplink$' \
                --filter label=com.docker.compose.project=local-proxy --filter label=com.docker.compose.service=corplink) || return
            if [[ -n $id ]]; then
                mount=$("${client[@]}" inspect -f '{{range .Mounts}}{{if and (eq .Destination "/data") (eq .Type "bind")}}{{println .Source}}{{end}}{{end}}' "$id") || return
                if [[ -n $mount && $mount -ef $login/data ]]; then
                    "${client[@]}" rm -f "$id" >/dev/null || return
                fi
            fi
            ;;
        Absent) ;;
        *) echo "无法确认 Colima 状态：$vm" >&2; return 1 ;;
    esac
    [[ $(stat -f '%d:%i' "$login") == "$current" ]] || { echo '登录目录再次变化，将重新检查。' >&2; return 1; }
    touch "$login/.storage-present"
    tmp=$(mktemp "${identity%/*}/.directory.XXXXXX")
    printf '%s\n' "$current" >"$tmp"
    mv -f "$tmp" "$identity"
    rm -f "$identity.pending"
}

recover_storage_directory() {
    local login=$1 identity="$2/corplink-directory" current vm=Absent
    current=$(stat -f '%d:%i' "$login")
    if [[ -f $identity || -f $identity.pending ]]; then
        if [[ ! -f $identity.pending && -f $login/.storage-present && $(cat "$identity") == "$current" ]]; then return 0; fi
        touch "$identity.pending"
        if [[ -n ${3:-} ]]; then
            vm=$3
        else
            vm=$(colima list --json | jq -rs 'map(select(.name=="default")) | .[0].status // "Absent"')
        fi
    fi
    finish_directory_recovery "$login" "$identity" "$current" "$vm" colima
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    set -euo pipefail
    umask 077
    source "$(dirname "$0")/environment.sh"
    use_colima_environment
    images="$HOME/.wayloom/docker"
    login="$HOME/.wayloom/corplink"
    if [[ ${1:-} != --locked ]]; then
        exec /usr/bin/lockf -k "$images/service.lock" /bin/bash "$0" --locked
    fi
    export PATH="$(dirname "$0")/../../bin:/Applications/Wayloom.app/Contents/Resources/corplink/bin:/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin"
    mkdir -p "$login/data" "$login/state" "$login/cache"
    recover_storage_directory "$login" "$images"
fi
