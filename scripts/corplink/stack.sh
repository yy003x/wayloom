#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/common.sh"
source "$root/scripts/colima.sh"
source "$root/scripts/corplink/storage-guard.sh"

if [[ ${1:-} == status ]]; then
    check_legacy_proxy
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
    force-stop)
        mkdir -p "$control" "$settings"
        next=$(mktemp "$generation_file.XXXXXX")
        /usr/bin/uuidgen >"$next"
        mv -f "$next" "$generation_file"
        touch "$settings/stopped" "$settings/colima-paused"
        rm -f "$settings/enabled" "$control/misses"
        lock="$settings/service.lock"
        if [[ $settings == "$HOME/.wayloom/corplink/state" ]]; then lock="$docker_root/service.lock"; fi
        # 守护任务可能正持锁等待无响应的来宾。超时后仍能停止本实例。
        if /usr/bin/lockf -k -t 2 "$lock" /bin/bash "$0" --locked force-stop; then exit 0; else rc=$?; fi
        [[ $rc == 75 ]] || exit "$rc"
        # 先中断来宾以唤醒旧启动，再在服务锁内确认最终状态。
        /bin/bash "$0" --locked force-stop
        locked "$0" --locked force-stop
        exit
        ;;
    start|init|reconfigure)
        remember_start
        if [[ $settings == "$HOME/.wayloom/corplink/state" &&
            $CORPLINK_DATA_DIR == "$HOME/.wayloom/corplink/data" ]]; then
            exec /usr/bin/lockf -k "$HOME/.wayloom/docker/service.lock" /bin/bash "$0" --storage-locked "$@"
        fi ;;
esac
case "${1:-}" in
    --locked|--storage-locked|--settings-locked) ;;
    *) locked "$0" --locked "$@"; exit ;;
esac
case "${2:-}" in
    start|init|reconfigure)
        remember_start
        guard_start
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
        check_start
        if [[ $1 != --locked && $CORPLINK_DATA_DIR -ef $HOME/.wayloom/corplink/data ]]; then
            recover_storage_directory "$HOME/.wayloom/corplink" "$HOME/.wayloom/docker" Running
        fi
        rm -f "$settings/colima-paused"
        /bin/bash "$root/scripts/corplink/service.sh" --locked "$2" "${3:-tps}"
        ;;
    force-stop)
        # 在 Wayloom 专用的 Colima 环境内停止。来宾可响应时保留其他容器。
        touch "$settings/stopped" "$settings/colima-paused"
        rm -f "$settings/enabled" "$control/misses"
        legacy_result=0
        (check_legacy_proxy force-stop) || legacy_result=$?
        [[ -d $COLIMA_HOME/default || -d $LIMA_HOME/colima ]] || exit "$legacy_result"
        bounded_docker() {
            bounded_command docker --context colima "$@"
        }
        if ids=$(bounded_docker ps -q --filter "name=^/${name}$" --filter label=com.docker.compose.project=local-proxy --filter label=com.docker.compose.service=corplink); then
            if [[ -n $ids ]]; then bounded_docker stop --timeout 0 "$ids" >/dev/null || echo '容器未响应，将检查专用虚拟机。' >&2; fi
            if remaining=$(bounded_docker ps -q); then
                while IFS= read -r id; do
                    if [[ -n $id && $id != "$ids" ]]; then
                        if [[ -n $ids && $remaining == *"$ids"* ]]; then fail '其他容器仍在运行，飞连容器未能停止。'; fi
                        echo '其他容器仍在运行，已保留虚拟机。'
                        exit "$legacy_result"
                    fi
                done <<<"$remaining"
            fi
        fi
        colima stop --force --profile default
        exit "$legacy_result"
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
