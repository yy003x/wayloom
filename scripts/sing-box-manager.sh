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
label=io.localproxy.manager
dir=/private/var/db/$label
plist=/Library/LaunchDaemons/$label.plist
socket=/private/var/run/$label.sock
# 在管理员锁内复核，避免自动更新把刚由其他入口卸载的服务装回来。
if [ "$op" = update ] && [ ! -e "$plist" ]; then fail 'TUN 服务已卸载'; fi
if [ ! -d "$dir" ]; then
    [ "$op" = install ] || fail '后台服务尚未安装'
    mkdir -m 700 "$dir"
fi
[ ! -L "$dir" ] && [ "$(stat -f '%u:%Lp' "$dir")" = 0:700 ] || fail '后台服务目录权限异常'
cd "$dir"
if [ -e owner ]; then [ "$(cat owner)" = "$owner" ] || fail '后台服务属于另一账户'; fi
if [ -e "$plist" ]; then
    [ ! -L "$plist" ] && [ "$(plutil -extract ProgramArguments.0 raw "$plist")" = "$dir/current/local-proxy" ] || fail '后台服务路径冲突'
fi
job=system/$label
loaded=false
if info=$(launchctl print "$job" 2>&1); then
    printf '%s\n' "$info" | awk -v p="$dir/current/local-proxy" '$1=="program" && $2=="=" && $3==p {ok=1} END {exit !ok}' || fail '活动后台服务路径冲突'
    loaded=true
fi
unload() {
    launchctl bootout "$job"
    i=0
    while launchctl print "$job" >/dev/null 2>&1; do
        [ "$i" -lt 100 ] || return 1
        sleep 0.1; i=$((i+1))
    done
}
old=$(readlink current || :)
case "$old" in ''|release.*) ;; *) fail '后台服务的版本目录异常' ;; esac
case "$old" in */*) fail '后台服务的版本路径异常' ;; esac
if [ "$op" = uninstall ]; then
    [ ! -e /Library/LaunchDaemons/io.localproxy.singbox-tun.plist ] && ! launchctl print system/io.localproxy.singbox-tun >/dev/null 2>&1 || fail '请先关闭 TUN 再卸载后台服务'
    [ ! -e tun-system-proxy.json ] || fail '后台仍持有系统代理租约，请先停止代理并完成清理'
    if "$loaded"; then unload; fi
    rm -f "$plist" "$socket" current owner
    if [ -n "$old" ]; then rm -rf "$old"; fi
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
printf '%s\n' "$7" > "$stage/manager.plist"
plutil -lint "$stage/manager.plist" >/dev/null
chmod 644 "$stage/manager.plist"
check_caller
printf '%s\n' "$owner" > owner
if "$loaded"; then unload; fi
publish() {
    ln -s "$1" "$stage/next"
    mv -fh "$stage/next" current
    install -m 644 current/manager.plist "$plist"
    launchctl bootstrap system "$plist"
}
rollback() {
    rc=$?; trap - EXIT
    if launchctl print "$job" >/dev/null 2>&1; then unload || fail "无法卸载候选服务，保留 $stage"; fi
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
