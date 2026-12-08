#!/bin/bash
# 独立运行 Make 或登录守护时，也能在首次读取状态前升级旧目录。
if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    set -eu
    old=$1
    dest=$2
    [[ ! -d $dest ]] || exit 0
    stage=$(mktemp -d "${dest}.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    # 同卷继续使用原锁；跨卷只在读取旧状态时持有原锁，升级后卸载旧卷也可以停服。
    if [[ -f $old/service.lock && $(stat -f %d "$old/service.lock") == "$(stat -f %d "$stage")" ]]; then
        ln "$old/service.lock" "$stage/service.lock"
    fi
    for name in enabled stopped colima-paused image-selection probe-urls before-migration; do
        if [[ -e $old/$name ]]; then cp -Rp "$old/$name" "$stage/"; fi
    done
    for file in "$old"/legacy-restart-*.json; do
        if [[ -f $file ]]; then cp -p "$file" "$stage/"; fi
    done
    mv "$stage" "$dest"
    exit 0
fi
export CORPLINK_DATA_DIR="${CORPLINK_DATA_DIR:-$HOME/.config/wayloom/corplink}"
control="${CORPLINK_STATE_DIR:-$HOME/.cache/wayloom/corplink}"
settings=$control
if [[ $control == "$HOME/.cache/wayloom/corplink" ]]; then
    settings="$HOME/.config/wayloom/corplink-state"
fi
legacy_data="$HOME/.local/share/local-proxy"
legacy_state="${XDG_STATE_HOME:-$HOME/.local/state}/local-proxy"

needs_storage_migration() {
    [[ ( -e $1 || -L $1 ) && ( ! -L $1 || $(readlink "$1") != "$2" ) &&
        ( ! -L $2 || $(readlink "$2") != "$1" ) ]]
}

migrate_corplink_storage() {
    local app bundled_cli
    if [[ -x "$root/../../Helpers/wayloom" && -f "$root/image.id" ]]; then
        "$root/../../Helpers/wayloom" migrate-corplink-storage
        return
    fi
    for app in /Applications/Wayloom.app "$HOME/Applications/Wayloom.app"; do
        bundled_cli="$app/Contents/Helpers/wayloom"
        if [[ -x $bundled_cli && -f "$app/Contents/Resources/corplink/scripts/corplink/storage.sh" ]] &&
            /usr/bin/grep -q 'corplink-state' "$app/Contents/Resources/corplink/scripts/corplink/storage.sh"; then
            "$bundled_cli" migrate-corplink-storage
            return
        fi
    done
    /bin/bash "$root/scripts/dev-env.sh" cargo run --quiet --locked --manifest-path "$root/Cargo.toml" \
        -p wayloom -- migrate-corplink-storage
}

if [[ $CORPLINK_DATA_DIR == "$HOME/.config/wayloom/corplink" ]] && needs_storage_migration "$legacy_data" "$CORPLINK_DATA_DIR"; then
    migrate_corplink_storage
fi

# 在旧守护使用的同一把锁内，一次性发布用户选择。清缓存或主动停止后不会重新导入旧哨兵。
if [[ $settings != "$control" && ! -d $settings ]]; then
    umask 077
    mkdir -p "$control" "${settings%/*}"
    previous_state=$control
    if [[ -d $legacy_state ]]; then previous_state=$legacy_state; fi
    if [[ ${1:-} == --locked || ( ${0##*/} == watchdog.sh && ${1:-} == tick ) ]]; then
        /bin/bash "${BASH_SOURCE[0]}" "$previous_state" "$settings"
    else
        /usr/bin/lockf -k "$previous_state/service.lock" /bin/bash "${BASH_SOURCE[0]}" "$previous_state" "$settings"
    fi
fi
