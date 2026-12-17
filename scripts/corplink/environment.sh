#!/bin/bash
# Finder、launchd 和源码入口为子进程提供相同的专用虚拟机和 Docker 客户端目录。
docker_root="$HOME/.wayloom/docker"
export COLIMA_HOME="$docker_root/colima"
export LIMA_HOME="$COLIMA_HOME/_lima"
export COLIMA_CACHE_HOME="$docker_root/cache"
export DOCKER_CONFIG="$docker_root/client"
(umask 077 && mkdir -p "$COLIMA_HOME" "$COLIMA_CACHE_HOME" "$DOCKER_CONFIG" "$HOME/.wayloom/tmp")
