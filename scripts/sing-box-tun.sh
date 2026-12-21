#!/bin/sh
# 系统后台服务只运行编译时内嵌的任务脚本。
set -eu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C
op=$1
owner=$2

[ "$(id -u)" = 0 ] || fail "系统 TUN 操作需要 macOS 管理员授权"
case "$owner" in ''|*[!0-9]*) fail "无效的调用用户" ;; esac
# 排队等待 TUN 锁的请求可能晚于卸载操作获得锁。
[ -e /private/var/db/io.wayloom.services/manager ] || fail "TUN 后台服务已卸载"

label=io.wayloom.tun
manage_job system "$label" "/private/var/db/$label" "/private/var/db/io.wayloom.services/tun.plist" "$@"
if [ "$op" = stop ]; then rm -f "/private/var/run/$label.sock"; fi
