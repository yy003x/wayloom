#!/bin/bash
# 服务启动后也可能发起构建，因此在切换到专用客户端前保留调用者的配置目录。
use_colima_environment() {
    export WAYLOOM_CALLER_DOCKER_CONFIG="${WAYLOOM_CALLER_DOCKER_CONFIG:-${DOCKER_CONFIG:-$HOME/.docker}}"
    docker_root="$HOME/.wayloom/docker"
    export COLIMA_HOME="$docker_root/colima"
    export LIMA_HOME="$COLIMA_HOME/_lima"
    export COLIMA_CACHE_HOME="$docker_root/cache"
    export DOCKER_CONFIG="$docker_root/client"
    (umask 077 && mkdir -p "$COLIMA_HOME" "$COLIMA_CACHE_HOME" "$DOCKER_CONFIG" "$HOME/.wayloom/tmp")
}
