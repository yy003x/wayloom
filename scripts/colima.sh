#!/bin/bash
# 日常飞连只启停 default 实例，构建脚本可按名称查询自己的实例。
source "$(dirname "${BASH_SOURCE[0]}")/corplink/environment.sh"
use_colima_environment
require_tool() {
    command -v "$1" >/dev/null || { echo "缺少 $1，请先运行 make deps。" >&2; return 1; }
}

launch_colima() {
    if [[ -z ${WAYLOOM_OPERATION_DIR:-} ]]; then start_colima_vm colima "$@"; return; fi
    start_colima_vm colima "$@" 2>&1 | while IFS= read -r line; do
        printf '%s\n' "$line" >&2
        case "$line" in
            *[Dd]ownload*) operation_phase '正在下载 Colima 虚拟机镜像' ;;
            *'Starting the instance'*|*'vm state change: running'*) operation_phase '正在引导 Colima 虚拟机' ;;
            *'SSH connection'*|*'guest agent is running'*) operation_phase '正在连接 Colima 来宾系统' ;;
            *'Boot scripts'*|*'provisioning'*) operation_phase '正在配置来宾系统与 Docker' ;;
        esac
    done
}

clean_colima_apt_cache() {
    # Lima 冷启动时可能重新下载索引。/run 随来宾重启清空，同一次开机只清理一次。
    operation_phase '正在回收 Colima 系统盘的 APT 缓存空间'
    /usr/bin/perl "$(dirname "${BASH_SOURCE[0]}")/corplink/bounded-command.pl" 45 \
        colima ssh --profile default -- sudo -n sh -ec '
            [ ! -f /run/wayloom-apt-distclean ] || exit 0
            apt-get distclean
            sync -f /
            fstrim /
            touch /run/wayloom-apt-distclean
        ' </dev/null || echo 'Colima 缓存清理未完成，下次启动重试。' >&2
}

configure_new_runtime_guest() {
    operation_phase '正在精简新建的飞连虚拟机'
    # 构建和 Compose 在宿主机发起。只调整新建的专用实例，保留已有实例的工具和日志设置。
    /usr/bin/perl "$(dirname "${BASH_SOURCE[0]}")/corplink/bounded-command.pl" 45 \
        colima ssh --profile default -- sudo -n sh -ec '
            mkdir -p /etc/systemd/journald.conf.d
            printf "[Journal]\nSystemMaxUse=32M\n" >/etc/systemd/journald.conf.d/wayloom.conf
            systemctl restart systemd-journald
            dpkg --remove docker-buildx-plugin docker-compose-plugin docker-model-plugin
        ' </dev/null || echo '飞连虚拟机磁盘优化未全部完成。' >&2
}

start_colima() {
    local state
    require_tool colima
    require_tool jq
    state=$(profile_state)
    if [[ $state == Running ]]; then
        clean_colima_apt_cache
        echo 'Colima default 已运行。'
        return 0
    fi
    require_tool docker
    operation_phase '正在启动 Colima 虚拟机'
    case "$state" in
        Absent)
            launch_colima --profile default --activate=false --ssh-config=false --runtime docker \
                --cpus 1 --memory 1 --disk 10 --dns 223.5.5.5 ;;
        Stopped) launch_colima --profile default --activate=false --dns 223.5.5.5 ;;
        *) echo "Colima default 当前为 $state，请用 colima status 查看。" >&2; return 1 ;;
    esac
    operation_phase '等待 Colima 中的 Docker 就绪'
    docker --context colima info --format '{{.ServerVersion}}' >/dev/null || return 1
    if [[ $state == Absent ]]; then configure_new_runtime_guest; fi
    clean_colima_apt_cache
    echo 'Colima default 和 Docker 已就绪。'
}

stop_colima() {
    local state
    require_tool colima
    require_tool jq
    state=$(profile_state)
    case "$state" in
        Absent|Stopped) echo 'Colima default 已停止或尚未创建。' ;;
        *) colima stop --profile default ;;
    esac
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
    source "$(dirname "$0")/corplink/common.sh"
    if [[ $1 == start || ${2:-} == start ]]; then remember_start; fi
    if [[ ${1:-} != --locked ]]; then locked "$0" --locked "$@"; exit; fi
    case "$2" in
        start) guard_start; start_colima; check_start; rm -f "$settings/colima-paused" ;;
        stop)
            touch "$settings/colima-paused"
            if [[ $(profile_state) == Running ]]; then stop_managed_if_running; fi
            stop_colima ;;
        *) fail '用法：make colima start 或 make colima stop' ;;
    esac
fi

