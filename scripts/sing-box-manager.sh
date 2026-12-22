#!/bin/sh
# 此安装器只在管理员批准安装、升级或卸载后台服务时执行。
set -eu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C
fail() { echo "$*" >&2; exit 1; }
op=$1; owner=$2
caller=${8:-}
check_caller() {
    case "$caller" in
        '') ;;
        *[!0-9]*|0) fail '安装请求无效' ;;
        *) kill -0 "$caller" 2>/dev/null || fail '安装操作已中断' ;;
    esac
}
check_caller
case "$op" in install|update|uninstall) ;; *) fail '未知的后台服务安装操作' ;; esac
case "$owner" in ''|0*|*[!0-9]*) fail '无效的安装账户' ;; esac
[ "$(id -u)" = 0 ] || fail '安装后台服务需要管理员批准'
progress_dir=${9:-}
install_phase() {
    check_caller
    if [ -n "$progress_dir" ]; then
        # 始终以请求账户打开进度文件，管理员进程不写入调用者提供的路径。
        /usr/bin/sudo -n -u "#$owner" -- /bin/sh -c 'test -f "$1/active" && printf "%s\n" "$2" > "$1/phase"' sh "$progress_dir" "$1"
    fi
}
install_phase '已获授权，正在检查后台服务'
label=io.wayloom.manager
dir=/private/var/db/$label
state=/private/var/db/io.wayloom.services
plist=$state/manager
socket=/private/var/run/$label.sock
# 在管理员锁内复核，避免自动更新把刚由其他入口卸载的服务装回来。
if [ "$op" = update ] && [ ! -e "$plist" ]; then fail 'TUN 服务已卸载'; fi
if [ ! -d "$dir" ]; then
    # 仅剩标记的卸载也要经过下方的服务归属和 TUN 检查。
    [ "$op" != update ] || fail '后台服务尚未安装'
    mkdir -m 700 "$dir"
fi
if [ ! -d "$state" ]; then mkdir -m 755 "$state"; fi
[ ! -L "$state" ] && [ "$(stat -f '%u:%Lp' "$state")" = 0:755 ] || fail '后台服务状态目录权限异常'
[ ! -L "$dir" ] && [ "$(stat -f '%u:%Lp' "$dir")" = 0:700 ] || fail '后台服务目录权限异常'
cd "$dir"
if [ -e owner ]; then [ "$(cat owner)" = "$owner" ] || fail '后台服务属于另一账户'; fi
job=system/$label
loaded=false
if info=$(launchctl print "$job" 2>&1); then
    printf '%s\n' "$info" | awk '/parent bundle identifier = io.localproxy\.(app|shared-desktop)$/ {ok=1} END {exit !ok}' || fail '后台服务未归属 Wayloom'
    if printf '%s\n' "$info" | awk '$1=="pid" && $2=="=" {ok=1} END {exit !ok}'; then loaded=true; fi
elif [ "$op" != uninstall ]; then
    fail '请先在登录项中允许 Wayloom 后台服务'
fi
unload() {
    rm -f "$plist"
    if ! launchctl print "$job" | awk '$1=="pid" && $2=="=" {ok=1} END {exit !ok}'; then return; fi
    launchctl kill SIGTERM "$job" || return 1
    i=0
    while launchctl print "$job" | awk '$1=="pid" && $2=="=" {ok=1} END {exit !ok}'; do
        [ "$i" -lt 100 ] || return 1
        sleep 0.1; i=$((i+1))
    done
}
old=$(readlink current || :)
case "$old" in ''|release.*) ;; *) fail '后台服务的版本目录异常' ;; esac
case "$old" in */*) fail '后台服务的版本路径异常' ;; esac
if [ "$op" = uninstall ]; then
    [ ! -e "$state/tun.plist" ] || fail '请先关闭 TUN 再卸载后台服务'
    # 首次启动的候选内核可能尚未发布启动项，不能仅按文件判断。
    if tun_info=$(launchctl print system/io.wayloom.tun 2>&1); then
        if printf '%s\n' "$tun_info" | awk '$1=="pid" && $2=="=" && $3>0 {found=1} END {exit !found}'; then
            fail '请先关闭 TUN 再卸载后台服务'
        fi
    else
        rc=$?
        case "$tun_info" in *"Could not find service"*) ;; *) [ "$rc" = 113 ] || fail "$tun_info" ;; esac
    fi
    [ ! -e tun-system-proxy.json ] || fail '后台仍持有系统代理租约，请先停止代理并完成清理'
    if "$loaded"; then unload; fi
    rm -f "$plist" "$socket" current owner
    if [ -n "$old" ]; then rm -rf "$old"; fi
    # 断电可能留下尚未发布的版本。只删除安装器在受保护目录内创建的已知文件。
    for stage in release.??????; do
        [ -d "$stage" ] && [ ! -L "$stage" ] || continue
        [ "$(stat -f '%u:%Lp' "$stage")" = 0:700 ] || fail '后台服务版本目录权限异常'
        rm -f "$stage/local-proxy" "$stage/sing-box" "$stage/build" "$stage/next"
        rmdir "$stage"
    done
    # 内置规则是程序创建的版本化缓存，跟随专用后台一起移除。
    if [ -d rules ]; then rm -rf "$dir/rules"; fi
    rmdir "$dir"
    exit 0
fi
stage=$(mktemp -d "$dir/release.XXXXXX")
trap 'rm -rf "$stage"' EXIT
install_phase '正在复制并校验 TUN 服务文件'
# 授权前计算的摘要只在安装时使用，日常请求无法提供可执行文件或路径。
cat "$3" > "$stage/local-proxy"
cat "$5" > "$stage/sing-box"
[ "$(openssl dgst -sha256 < "$stage/local-proxy")" = "$4" ] && [ "$(openssl dgst -sha256 < "$stage/sing-box")" = "$6" ] || fail '授权期间安装文件已改变'
chmod 700 "$stage/local-proxy" "$stage/sing-box"
codesign --verify --strict "$stage/local-proxy"
codesign --verify --strict "$stage/sing-box"
printf '%s\n%s\n' "$4" "$6" > "$stage/build"
check_caller
printf '%s\n' "$owner" > owner
if "$loaded"; then unload; fi
publish() {
    ln -s "$1" "$stage/next"
    mv -fh "$stage/next" current
    touch "$plist"
    chmod 644 "$plist"
    launchctl kickstart -k "$job"
}
rollback() {
    rc=$?; trap - EXIT
    unload || fail "无法卸载候选服务，保留 $stage"
    if [ -n "$old" ]; then publish "$old" || fail "无法恢复原后台服务，保留 $stage"; else rm -f current "$plist" "$socket" owner; fi
    rm -rf "$stage"
    exit "$rc"
}
trap rollback EXIT
install_phase '正在注册系统 TUN 后台服务'
publish "${stage##*/}"
# 候选服务须以 root 身份在固定套接字应答，才可清理已替换的构建目录。
i=0
install_phase '等待系统 TUN 后台服务就绪'
until "$stage/local-proxy" service-manager-ready >/dev/null 2>&1; do
    check_caller
    [ "$i" -lt 60 ] || fail '后台服务未就绪'
    sleep 0.1; i=$((i+1))
done
check_caller
trap - EXIT
if [ -n "$old" ]; then rm -rf "$old"; fi
# 旧服务仍在运行时，只在新管理服务就绪后交接现有配置。
if [ -f /Library/LaunchDaemons/io.localproxy.manager.plist ]; then
    "$stage/local-proxy" service-migrate-legacy
fi
