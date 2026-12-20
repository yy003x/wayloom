#!/bin/bash
source "$(dirname "${BASH_SOURCE[0]}")/../download-cache.sh"

use_colima_environment() {
    export WAYLOOM_CALLER_DOCKER_CONFIG="${WAYLOOM_CALLER_DOCKER_CONFIG:-${DOCKER_CONFIG:-$HOME/.docker}}"
    case ${1:-runtime} in
        runtime) docker_root="$HOME/.wayloom/docker" ;;
        build) docker_root="$HOME/.wayloom/docker/build" ;;
        *) echo "未知 Colima 环境：$1" >&2; return 1 ;;
    esac
    # 创建 context 之前先清除调用者的实例和连接选择，避免子命令连到其他 Docker。
    unset COLIMA_PROFILE DOCKER_CONTEXT DOCKER_HOST DOCKER_TLS DOCKER_TLS_VERIFY DOCKER_CERT_PATH BUILDX_BUILDER
    export COLIMA_HOME="$docker_root/colima"
    export LIMA_HOME="$COLIMA_HOME/_lima"
    export COLIMA_CACHE_HOME="$HOME/.wayloom/run/work/colima-${1:-runtime}"
    export DOCKER_CONFIG="$docker_root/client"
    export BUILDX_CONFIG="$DOCKER_CONFIG/buildx"
    (umask 077 && mkdir -p "$COLIMA_HOME" "$DOCKER_CONFIG")
}

# 调用方已持有服务锁或构建实例锁。Colima 的原生缓存文件名来自下载地址，
# 内容摘要单独记在 docker/ 下，只采信成功导入的镜像。
start_colima_vm() (
    local instance=$1 record shared key digest image name restored=''
    shift
    if [[ -f $LIMA_HOME/$instance/disk ]]; then
        colima start "$@" || return $?
        # 首次导入时宿主若被强杀，直到已有系统盘成功启动才回收残留下载。
        rm -rf "$COLIMA_CACHE_HOME/caches"
        return
    fi
    umask 077
    record=$(colima_image_record) || return 1
    shared="$HOME/.wayloom/cache/downloads/colima"
    # 中途强停可能留下未下载完的文件，不能让 Colima 将它当作已验收的输入。
    rm -rf "$COLIMA_CACHE_HOME/caches" || return 1
    mkdir -p "$COLIMA_CACHE_HOME/caches" || return 1
    trap 'rm -rf "$COLIMA_CACHE_HOME/caches"' EXIT
    if [[ -f $record ]] && read -r key digest <"$record" &&
        [[ $key =~ ^[0-9a-f]{64}$ && $digest =~ ^[0-9a-f]{64}$ ]]; then
        image="$COLIMA_CACHE_HOME/caches/$key"
        if restore_archive "$shared/$digest" "$digest" "$image"; then
            restored=$image
        else
            rm -f "$image" || return 1
        fi
    fi
    colima start "$@" || return $?
    # 仅发布 Colima 实际选用的原始下载文件，排除转换盘、来宾数据盘和自定义镜像。
    image=$(limactl list --json "$instance" | jq -er '.config.images[0].location') || {
        echo '虚拟机已启动，未取得可缓存的基础镜像。' >&2
        return 0
    }
    image=${image%.raw}
    [[ $image != "$restored" ]] || return 0
    name=${image##*/}
    [[ $name =~ ^[0-9a-f]{64}$ && $image == "$COLIMA_CACHE_HOME/caches/$name" && -f $image ]] || return 0
    digest=$(archive_digest "$image") && [[ $digest =~ ^[0-9a-f]{64}$ ]] &&
        publish_archive "$image" "$shared/$digest" &&
        printf '%s %s\n' "$name" "$digest" >"$COLIMA_CACHE_HOME/caches/.image-source" &&
        publish_archive "$COLIMA_CACHE_HOME/caches/.image-source" "$record" ||
        echo '虚拟机已启动，未能保存基础镜像缓存。' >&2
)

operation_phase() {
    if [[ -n ${WAYLOOM_OPERATION_DIR:-} ]]; then
        printf '%s\n' "$1" >"$WAYLOOM_OPERATION_DIR/phase"
    fi
}

profile_state() {
    colima list --json | jq -rs --arg profile "${1:-default}" 'map(select(.name == $profile)) | .[0].status // "Absent"'
}
