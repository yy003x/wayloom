#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
source "$root/scripts/colima.sh"
source "$root/scripts/corplink/storage-guard.sh"
# 从 Finder 启动也能找到随包工具。其他已有 Colima 配置仍可使用本机的可选组件。
if [[ -d $root/bin ]]; then
    export PATH="$root/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-/usr/bin}"
fi

if [[ ${1:-} == status ]]; then
    vm=$(profile_state)
    container=stopped
    auth=
    if [[ $vm == Running ]]; then
        id=$(managed_id)
        if [[ -n $id ]]; then
            container=$(dc inspect --format '{{.State.Status}}' "$id")
            if [[ $container == running ]]; then auth=$(auth_state) || auth=connecting; fi
        fi
    fi
    configured=false
    company=''
    method=tps
    notice=''
    if [[ -f $CORPLINK_DATA_DIR/config.json ]]; then
        configured=true
        if id=$(password_id "$CORPLINK_DATA_DIR/config.json" 2>/dev/null) &&
            company=$(jq -er '.company_name' "$CORPLINK_DATA_DIR/config.json" 2>/dev/null); then
            if [[ -n $id ]]; then method=password; fi
        else
            method=''
            notice='飞连配置无法读取。可以查询或停止当前容器，修复 config.json 后可重新启动。'
        fi
    fi
    if [[ -z $notice ]] && compgen -G "$settings/pending-passwords/*" >/dev/null; then notice='有待清理的旧飞连凭据，下次启动会重试。'; fi
    jq -cn --arg vm "$vm" --arg container "$container" --arg auth "$auth" --arg method "$method" --arg company "$company" --arg notice "$notice" \
        --argjson configured "$configured" '{vm:$vm,container:$container,auth:$auth,configured:$configured,method:(if $method=="" then null else $method end),company:$company,notice:$notice}'
    exit
fi

case "${1:-}" in
    start|init|reconfigure)
        if migrated_storage && [[ $settings == "$HOME/.config/wayloom/corplink-state" &&
            $CORPLINK_DATA_DIR == "$HOME/.config/wayloom/corplink" ]]; then
            exec /usr/bin/lockf -k "$HOME/.wayloom/docker/service.lock" /bin/bash "$0" --storage-locked "$@"
        fi ;;
esac
case "${1:-}" in
    --locked|--storage-locked|--settings-locked) ;;
    *) locked "$0" --locked "$@"; exit ;;
esac
case "${2:-}" in
    start|init|reconfigure)
        if [[ $1 == --storage-locked ]]; then
            # 修复旧锁后，完整迁移的配置与当前进程共用同一个锁文件。
            prepare_storage_links "$HOME/.wayloom/corplink" "$HOME/.wayloom/docker"
            mkdir -p "$control" "$settings"
            if [[ ! $settings/service.lock -ef $HOME/.wayloom/docker/service.lock ]]; then
                locked "$0" --settings-locked "${@:2}"
                exit
            fi
        fi
        start_colima </dev/null
        if [[ $1 != --locked && $CORPLINK_DATA_DIR -ef $HOME/.wayloom/corplink/data ]]; then
            recover_storage_directory "$HOME/.wayloom/corplink" "$HOME/.wayloom/docker" Running
        fi
        rm -f "$settings/colima-paused"
        exec /bin/bash "$root/scripts/corplink/service.sh" --locked "$2" "${3:-tps}"
        ;;
    stop)
        /bin/bash "$root/scripts/corplink/service.sh" --locked stop
        if [[ $(profile_state) == Running ]]; then
            running=$(dc ps --format '{{.Names}}')
            if [[ -n $running ]]; then
                echo '飞连已停止。Colima 仍有其他容器运行，已保留虚拟机。'
                exit 0
            fi
        fi
        touch "$settings/colima-paused"
        stop_colima
        ;;
    *) fail '飞连运行环境支持 status、start、init、reconfigure 和 stop。' ;;
esac
