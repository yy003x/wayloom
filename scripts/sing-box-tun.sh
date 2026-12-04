#!/bin/sh
# 系统后台服务只运行编译时内嵌的任务脚本。
set -eu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C
op=$1
owner=$2

[ "$(id -u)" = 0 ] || fail "系统 TUN 操作需要 macOS 管理员授权"
case "$owner" in ''|*[!0-9]*) fail "无效的调用用户" ;; esac

# 旧版 App 的受管任务只在迁移已激活的旧 TUN 时访问。移除启动标记，避免重启后重新接管。
if [ "$op" = legacy-stop ] || [ "$op" = legacy-logs ]; then
    legacy='/Library/Application Support/io.localproxy.tun'
    [ ! -L "$legacy" ] && [ -d "$legacy" ] && [ "$(stat -f '%u:%Lp' "$legacy")" = 0:700 ] || fail "旧版 TUN 目录不可验证"
    if [ "$op" = legacy-logs ]; then exec tail -c 32768 "$legacy/sing-box.log"; fi
    rm -f "$legacy/enabled"
    launchctl bootout system/io.localproxy.tun
    exit 0
fi

label=io.localproxy.singbox-tun
manage_job system "$label" "/private/var/db/$label" "/Library/LaunchDaemons/$label.plist" "$@"
if [ "$op" = stop ]; then rm -f "/private/var/run/$label.sock"; fi
