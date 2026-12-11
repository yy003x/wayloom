#!/bin/bash
# 本机目录迁移后的兼容守护。旧版 App 依然可以从原路径启动和修改配置。

link_if_absent() {
    local target=$1 link=$2
    if [[ ! -e $link && ! -L $link ]]; then
        ln -s "$target" "$link" && return 0
    fi
    [[ -L $link && $(readlink "$link") == "$target" ]]
}

restore_service_lock() {
    local lock=$1 legacy="$2/service.lock" retired="$2/.service.lock.previous" next="$2/.service.lock.next"
    if ! link_if_absent "$lock" "$legacy"; then
        [[ -f $legacy && ! -L $legacy ]] || { echo "服务锁路径异常：$legacy" >&2; return 1; }
        if [[ ! $legacy -ef $lock ]]; then
            # 保留旧 inode 的入口，兼容正在持锁或已经排队的旧版 App。
            if [[ ! -e $retired ]]; then ln "$legacy" "$retired"; fi
            [[ ! -L $retired && $retired -ef $legacy ]] || { echo '旧服务锁与迁移记录不一致。' >&2; return 1; }
            link_if_absent "$lock" "$next"
            /usr/bin/lockf -kn "$retired" /bin/bash -ec '
                [[ ! -L $1 && $1 -ef $2 ]] || exit 1
                /bin/mv -f "$3" "$1"
            ' guard "$legacy" "$retired" "$next"
        fi
    fi
    if [[ -e $retired ]]; then
        # 新调用已转向外层锁。等待在切换前排队的旧调用退出后，才操作容器或确认目录。
        [[ -f $retired && ! -L $retired && ! $retired -ef $lock ]] || return 1
        /usr/bin/lockf -kn "$retired" /usr/bin/true
        rm "$retired"
    fi
}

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

migrated_storage() {
    [[ -d $HOME/.wayloom/docker && -L $HOME/.config/wayloom && -L $HOME/.wayloom/config/corplink ]]
}

prepare_storage_links() {
    local login=$1 images=$2 selection
    mkdir -p "$login/data" "$login/state" "$login/passwords" "$login/cache"
    restore_service_lock "$images/service.lock" "$login/state"
    # 旧版本通过原子替换更新镜像选择，可能把兼容链接替换成普通文件。
    selection="$login/state/image-selection"
    if [[ -f $selection && ! -L $selection ]]; then mv -f "$selection" "$images/image-selection"; fi
    link_if_absent "$images/image-selection" "$selection"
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
    migrated_storage || exit 0
    images="$HOME/.wayloom/docker"
    login="$HOME/.wayloom/corplink"
    if [[ ${1:-} != --locked ]]; then
        exec /usr/bin/lockf -k "$images/service.lock" /bin/bash "$0" --locked
    fi
    export PATH="$(dirname "$0")/../../bin:/Applications/Wayloom.app/Contents/Resources/corplink/bin:/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin"
    prepare_storage_links "$login" "$images"
    recover_storage_directory "$login" "$images"
fi
