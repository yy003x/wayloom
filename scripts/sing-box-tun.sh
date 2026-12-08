#!/bin/sh
# 系统后台服务只运行编译时内嵌的任务脚本。
set -eu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C
op=$1
owner=$2

[ "$(id -u)" = 0 ] || fail "系统 TUN 操作需要 macOS 管理员授权"
case "$owner" in ''|*[!0-9]*) fail "无效的调用用户" ;; esac

label=io.localproxy.singbox-tun
manage_job system "$label" "/private/var/db/$label" "/Library/LaunchDaemons/$label.plist" "$@"
if [ "$op" = stop ]; then rm -f "/private/var/run/$label.sock"; fi
