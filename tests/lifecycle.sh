#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
source scripts/dev-env.sh
if [[ ${1:-} == --live ]]; then
    source scripts/corplink/common.sh
    desired || fail '本机代理未启用。'
    launchctl print "gui/$(id -u)/local-proxy.corplink" >/dev/null || fail '请先安装登录守护。'
    /bin/bash scripts/corplink/check.sh check
    id=$(managed_id)
    [[ -n $id ]] || fail '本项目容器不存在。'
    echo '正在停止本项目容器，验证登录守护能否恢复代理。'
    # 模拟单独丢失容器进程，保留用户此前记录的运行意图。
    dc stop "$id" >/dev/null
    for ((i=0; i<150; i++)); do
        if [[ $(auth_state || :) == ready ]] && /bin/bash scripts/corplink/check.sh check; then
            echo '本机容器已由守护任务恢复，目标 URL 可访问。'
            exit 0
        fi
        sleep 1
    done
    fail '150 秒内本机守护未恢复目标访问。'
fi
for f in scripts/*.sh scripts/corplink/*.sh tests/*.sh; do /bin/bash -n "$f"; done
plutil -lint launchd/local-proxy.corplink.plist
jq -e '.force_protocol=="tcp" and .route_mode=="split" and .platform=="lark"' config/corplink.example.json >/dev/null
sandbox=$(mktemp -d "$TMPDIR/lifecycle.XXXXXX")
trap 'rm -rf "$sandbox"' EXIT
export CORPLINK_DATA_DIR="$sandbox/config" CORPLINK_STATE_DIR="$sandbox/state"
HOME="$sandbox/archive-home" /bin/bash -eu <<'CHECK_ARCHIVES'
    source scripts/download-cache.sh
    mkdir -p "$HOME/work"
    work="$HOME/work"
    printf '打包依赖\n' >"$work/source"
    digest=$(archive_digest "$work/source")
    packaging_archive "$digest" "$work/first" curl -qfsS "file://$work/source" -o
    unused=$(printf unused | shasum -a 256 | cut -d' ' -f1)
    touch "$HOME/.wayloom/cache/downloads/packaging/$unused"
    pin_downloads "$work/inputs" "packaging/$digest"
    test ! -e "$work/inputs/packaging/$unused"
    rm -rf "$HOME/.wayloom/cache"
    packaging_archive "$digest" "$work/from-pin" curl -qfsS "file://$work/missing" -o
    cmp "$work/source" "$work/from-pin"
    unset WAYLOOM_DOWNLOAD_INPUTS
    cache_file="$HOME/.wayloom/cache/downloads/packaging/$digest"
    mkdir -p "${cache_file%/*}"
    echo damaged >"$cache_file"
    packaging_archive "$digest" "$work/repaired" curl -qfsS "file://$work/source" -o
    cmp "$work/source" "$cache_file"
    rm -rf "$HOME/.wayloom/cache"
    touch "$HOME/.wayloom/cache"
    packaging_archive "$digest" "$work/uncached" curl -qfsS "file://$work/source" -o
    cmp "$work/source" "$work/uncached"
CHECK_ARCHIVES
# 与 App 一样优先使用 macOS 自带的 jq，覆盖不同版本的表达式优先级差异。
HOME="$sandbox/home" PATH="/usr/bin:/bin:$PATH" /bin/bash -eu <<'CHECK_COMPANY'
    source scripts/corplink/common.sh
    mkdir -p "$CORPLINK_DATA_DIR"
    configure_company first
    conf="$CORPLINK_DATA_DIR/config.json"
    jq '. + {interface_name:"office",server:"old",code:"old",private_key:"old",state:"Login",socks5_password:"local",route_mode:"full"}' "$conf" >"$conf.new"
    mv "$conf.new" "$conf"
    mkdir -p "$settings"
    touch "$CORPLINK_DATA_DIR/office_cookies.json"
    printf 'first CA\n' >"$CORPLINK_DATA_DIR/control-ca.pem"
    printf 'https://first.test/\n' >"$settings/probe-urls"
    configure_company corrected
    jq -e '.company_name=="corrected" and .socks5_password=="local" and .route_mode=="full" and .interface_name=="office" and (.server // .code // .private_key // .state)==null' "$conf" >/dev/null
    test ! -e "$CORPLINK_DATA_DIR/office_cookies.json"
    test ! -e "$CORPLINK_DATA_DIR/control-ca.pem"
    test ! -e "$settings/probe-urls"
    printf 'second CA\n' >"$CORPLINK_DATA_DIR/control-ca.pem"
    printf 'https://second.test/\n' >"$settings/probe-urls"
    configure_company first
    test "$(cat "$CORPLINK_DATA_DIR/control-ca.pem")" = "first CA"
    test "$(cat "$settings/probe-urls")" = "https://first.test/"
    configure_company corrected
    jq '.server="https://private.example" | .directory_gateway_tls=false' "$conf" >"$conf.new"
    mv "$conf.new" "$conf"
    configure_company corrected
    jq -e '.server=="https://private.example" and .directory_gateway_tls==false' "$conf" >/dev/null
    test "$(cat "$CORPLINK_DATA_DIR/control-ca.pem")" = "second CA"
    test "$(cat "$settings/probe-urls")" = "https://second.test/"
    test "$(stat -f %Lp "$conf")" = 600
    configure_company different
    jq -e '(.server == null) and (has("directory_gateway_tls")|not)' "$conf" >/dev/null
CHECK_COMPANY
/bin/bash -eu <<'CHECK_STORAGE'
    source scripts/corplink/storage-guard.sh
    root=$(mktemp -d "$TMPDIR/storage.XXXXXX")
    trap 'rm -rf "$root"' EXIT
    login="$root/login"
    images="$root/docker"
    state="$login/state"
    mkdir -p "$state" "$images"
    lock="$images/service.lock"
    legacy="$state/service.lock"
    touch "$lock" "$legacy"
    # 用与旧 App 相同的 BSD 锁占住普通文件，确保迁移不会绕过它。
    exec 9<"$legacy"
    /usr/bin/lockf 9
    /usr/bin/lockf -k "$lock" /bin/bash -eu -c '
        source scripts/corplink/storage-guard.sh
        restore_service_lock "$1" "$2"
    ' guard "$lock" "$state" 9<&- &
    guard_pid=$!
    for ((i=0; i<100; i++)); do
        [[ ! -L $state/.service.lock.next ]] || break
        sleep 0.05
    done
    [[ -L $state/.service.lock.next && ! -L $legacy ]]
    exec 9<&-
    wait "$guard_pid"
    [[ -L $legacy && $legacy -ef $lock && ! -e $state/.service.lock.previous ]]

    identity="$images/corplink-directory"
    printf 'previous\n' >"$identity"
    touch "$identity.pending"
    current=$(stat -f '%d:%i' "$login")
    finish_directory_recovery "$login" "$identity" "$current" Stopped colima
    [[ $(cat "$identity") == previous && -f $identity.pending && ! -e $login/.storage-present ]]
    if finish_directory_recovery "$login" "$identity" "$current" Running "missing-$(uuidgen)" 2>/dev/null; then exit 1; fi
    [[ $(cat "$identity") == previous && -f $identity.pending && ! -e $login/.storage-present ]]
    finish_directory_recovery "$login" "$identity" "$current" Absent colima
    [[ $(cat "$identity") == "$current" && ! -e $identity.pending && -f $login/.storage-present ]]

    # 从 App 的启动入口进入迁移目录。遇到异常旧锁必须在操作 Colima 前退出。
    export HOME="$root/home" COLIMA_HOME="$root/no-vm" LIMA_HOME="$root/no-vm"
    unset CORPLINK_DATA_DIR CORPLINK_STATE_DIR
    touch "$COLIMA_HOME"
    base="$HOME/.wayloom"
    mkdir -p "$HOME/.config" "$base/config" "$base/docker" "$base/corplink/state"
    ln -s "$base/config" "$HOME/.config/wayloom"
    ln -s "$base/corplink/data" "$base/config/corplink"
    ln -s "$base/corplink/state" "$base/config/corplink-state"
    ln -s "$lock" "$base/corplink/state/service.lock"
    if /bin/bash scripts/corplink/stack.sh start >"$root/start.log" 2>&1; then exit 1; fi
    grep -F '服务锁路径异常' "$root/start.log" >/dev/null
    [[ -f $base/docker/service.lock && -L $base/corplink/state/service.lock ]]

    rm "$base/corplink/state/service.lock"
    /bin/bash scripts/corplink/storage-guard.sh
    source scripts/corplink/image.sh
    settings="$base/config/corplink-state"
    record_image_selection manual selected
    [[ -L $settings/image-selection && $(cat "$base/docker/image-selection") == "manual selected" ]]
CHECK_STORAGE
HOME="$sandbox/home" /bin/bash -eu <<'CHECK_INTENT'
    source scripts/corplink/common.sh
    if desired; then exit 1; fi
    mkdir -p "$control"
    touch "$control/enabled"
    desired
    touch "$control/colima-paused"
    if desired; then exit 1; fi
    rm -f "$control/enabled" "$control/colima-paused"
    /bin/bash scripts/corplink/watchdog.sh recover
    test ! -e "$control/enabled"
CHECK_INTENT
# 停止请求可能正好落在启动任务最后一次检查与写 enabled 之间。
HOME="$sandbox/home" CORPLINK_STATE_DIR="$sandbox/force-stop" /bin/bash -eu <<'CHECK_FORCE_STOP'
    source scripts/corplink/common.sh
    mkdir -p "$settings"
    remember_start
    /usr/bin/lockf -k "$settings/service.lock" /bin/bash -ec '
        source scripts/corplink/common.sh
        guard_start
        touch "$settings/starting"
        until [[ -f $settings/stopped ]]; do
            (( SECONDS < 10 )) || exit 2
            sleep 0.05
        done
        touch "$settings/enabled"
        rm "$settings/stopped"
    ' &
    worker=$!
    until [[ -f $settings/starting ]]; do
        (( SECONDS < 10 )) || exit 2
        sleep 0.05
    done
    /bin/bash scripts/corplink/stack.sh force-stop
    if wait "$worker"; then exit 1; else [[ $? == 1 ]]; fi
    if check_start; then exit 1; fi
    [[ -f $settings/stopped && -f $settings/colima-paused && ! -e $settings/enabled ]]
CHECK_FORCE_STOP
# 登录守护在独立进程中继承旧 plist。只替换曾自动写入的默认路径。
for data_dir in "$sandbox/home/.config/wayloom/corplink" "$sandbox/custom-data"; do
    expected=$data_dir
    if [[ $data_dir != "$sandbox/custom-data" ]]; then expected="$sandbox/home/.wayloom/corplink/data"; fi
    HOME="$sandbox/home" CORPLINK_DATA_DIR="$data_dir" CORPLINK_STATE_DIR="$sandbox/idle-state" \
        /bin/bash -ec 'expected_data=$1; source "$0" recover; test "$CORPLINK_DATA_DIR" = "$expected_data"' \
        "$root/scripts/corplink/watchdog.sh" "$expected"
done
# 解析部署文件，检查端口仅对回环地址开放，容器故障由 Docker 恢复。
HOME="$sandbox/home" source scripts/corplink/common.sh
docker_context=default
compose config --format json | jq -e '.services.corplink |
    .restart=="unless-stopped" and .read_only and .environment.WAYLOOM_MANAGED_DATA=="1" and
    ([.ports[] | [.host_ip,.published]] | sort) == [["127.0.0.1","1080"],["127.0.0.1","18080"]] and
    (.cap_add|index("NET_ADMIN")!=null)' >/dev/null
echo '部署配置、守护启停意图和暂停状态检查通过。'
