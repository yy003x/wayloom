#!/bin/sh
# 普通用户的隔离 launchd 验证和系统 TUN 安装共用相同的启停与校验逻辑。
fail() { echo "$*" >&2; exit 1; }

ready_timeout() {
    # plutil 以 raw 读取数组时返回元素个数。只有远程规则集可能在启动时等待下载。
    if count=$(plutil -extract route.rule_set raw -expect array "$1" 2>/dev/null); then
        index=0
        while [ "$index" -lt "$count" ]; do
            if [ "$(plutil -extract "route.rule_set.$index.type" raw "$1" 2>/dev/null)" = remote ]; then
                echo 60; return
            fi
            index=$((index+1))
        done
    fi
    echo 7
}

manage_job() (
    set -eu
    umask 077
    domain=$1; label=$2; dir=$3; plist=$4
    shift 4
    op=$1; owner=$2
    case "$op" in start|replace|suspend|resume|stop|logs) ;; *) fail "未知 TUN 操作" ;; esac
    if [ ! -d "$dir" ]; then
        [ "$op" = start ] || fail "独立 TUN 服务目录不存在"
        mkdir -m 700 "$dir"
    fi
    [ ! -L "$dir" ] && [ "$(stat -f '%u:%Lp' "$dir")" = "$(id -u):700" ] || fail "系统 TUN 运行目录权限异常"
    cd "$dir"
    if [ -f owner ] && [ "$(cat owner)" != "$owner" ]; then fail "该 TUN 服务属于另一用户"; fi

    if [ "$op" = logs ]; then
        if [ -f service.log ]; then exec tail -c 32768 service.log; fi
        echo '暂无 TUN 日志'; exit 0
    fi

    # 接管或卸载前同时核对固定的标签和可执行路径。
    previous=
    if [ -e "$plist" ]; then
        [ ! -L "$plist" ] && [ "$(plutil -extract Label raw "$plist")" = "$label" ] || fail "已存在其他服务的 plist"
        program=$(plutil -extract ProgramArguments.0 raw "$plist")
        case "$program" in
            "$dir/slot-a/local-proxy"|"$dir/slot-b/local-proxy") previous=${program%/*} ;;
            *) fail "系统任务路径不符" ;;
        esac
    fi
    unload() {
        if [ "$bundled" = true ]; then
            select_slot off || return 1
            if ! running; then return 0; fi
            launchctl kill SIGTERM "$domain/$label" || return 1
        else
            launchctl bootout "$domain/$label" || return 1
        fi
        i=0
        while running; do
            [ "$i" -lt 50 ] || return 1
            sleep 0.1; i=$((i+1))
        done
    }
    bundled=false
    if [ "$domain/$label" = system/io.wayloom.tun ]; then bundled=true; fi
    selector=/private/var/run/io.wayloom.tun.slot
    select_slot() {
        next=$(mktemp "$selector.XXXXXX") || return 1
        printf '%s\n' "$1" > "$next" && mv -f "$next" "$selector"
    }
    running() {
        info=$(launchctl print "$domain/$label" 2>/dev/null) || return 1
        if "$bundled"; then printf '%s\n' "$info" | awk '$1=="pid" && $2=="=" {found=1} END {exit !found}'; fi
    }
    start_slot() {
        if "$bundled"; then
            select_slot "${1##*/}" && launchctl kickstart "$domain/$label"
        else
            launchctl bootstrap "$domain" "$2"
        fi
    }
    loaded=false
    if job=$(launchctl print "$domain/$label" 2>&1); then
        if "$bundled"; then
            printf '%s\n' "$job" | awk '/parent bundle identifier = io.localproxy\.(app|shared-desktop)$/ {found=1} END {exit !found}' || fail "TUN 服务未归属 Wayloom"
            if running; then loaded=true; fi
        else
            program=$(printf '%s\n' "$job" | sed -n 's/^[[:space:]]*program = //p' | head -1)
            case "$program" in
                "$dir/slot-a/local-proxy"|"$dir/slot-b/local-proxy") ;;
                *) fail "活动服务路径不符" ;;
            esac
            loaded=true
        fi
        if "$loaded" && [ "$op" = start ]; then fail "独立 TUN 服务已经启动"; fi
    else
        rc=$?
        case "$job" in *"Could not find service"*) ;; *) [ "$rc" = 113 ] || fail "$job" ;; esac
    fi
    if [ "$op" = stop ]; then
        if "$bundled" || "$loaded"; then unload || fail "等待 TUN 服务停止失败"; fi
        rm -f "$plist"
        if "$bundled"; then rm -f "$selector"; fi
        rm -rf slot-a slot-b
        exit 0
    fi
    if [ "$op" != start ]; then [ -n "$previous" ] || fail "缺少已验收的 TUN 启动项"; fi
    if [ "$op" = suspend ]; then
        # launchd 可能正在等待重启，暂时没有 PID 也要先把槽位切到 off。
        if "$bundled" || "$loaded"; then unload || fail "原 TUN 服务未能停止"; fi
        exit 0
    fi

    stage=$(mktemp -d "$dir/stage.XXXXXX")
    next_plist=
    cleanup() {
        if [ -n "$next_plist" ]; then rm -f "$next_plist"; fi
        rm -rf "$stage"
    }
    trap cleanup EXIT
    ready() {
        seconds=$(ready_timeout "$1/runtime.json")
        deadline=$(( $(date +%s) + seconds ))
        while [ "$(date +%s)" -lt "$deadline" ]; do
            if "$1/local-proxy" service-ready "$domain/$label" "$1/runtime.json" >/dev/null 2>"$stage/ready.err"; then return 0; fi
            sleep 0.15
        done
        cat "$stage/ready.err" >&2
        return 1
    }
    if [ "$op" = resume ]; then
        if ! "$loaded"; then start_slot "$previous" "$plist"; fi
        ready "$previous" || fail "原 TUN 控制端口未就绪，已保留启动项"
        if "$bundled"; then rm -f "$selector"; fi
        exit 0
    fi

    kernel=$3; kernel_hash=$4; config=$5; config_hash=$6; definition=$7; controller=$8; controller_hash=$9
    slot="$dir/slot-a"
    if [ "$previous" = "$slot" ]; then slot="$dir/slot-b"; fi
    digest() { openssl dgst -sha256 < "$1"; }
    # 发布前核对独立运行副本与已批准的程序、已渲染的配置一致。
    cat "$kernel" > "$stage/sing-box"
    cat "$config" > "$stage/runtime.json"
    cat "$controller" > "$stage/local-proxy"
    shift 9
    if [ "${1:-}" = --snapshot ]; then
        cat "$2" > "$stage/snapshot.json"
        shift 2
    fi
    [ "$(digest "$stage/local-proxy")" = "$controller_hash" ] && [ "$(digest "$stage/sing-box")" = "$kernel_hash" ] && [ "$(digest "$stage/runtime.json")" = "$config_hash" ] || fail "授权期间安装输入发生变化"
    chmod 700 "$stage/sing-box" "$stage/local-proxy"
    codesign --verify --strict "$stage/sing-box"
    codesign --verify --strict "$stage/local-proxy"
    "$stage/sing-box" check -c "$stage/runtime.json"
    printf '%s\n' "$definition" > "$stage/job.plist"
    # plutil 按数组下标写入会插入元素，先清空启动参数再按顺序构造。
    plutil -replace ProgramArguments -json '[]' "$stage/job.plist"
    plutil -insert ProgramArguments.0 -string "$slot/local-proxy" "$stage/job.plist"
    plutil -insert ProgramArguments.1 -string service-run "$stage/job.plist"
    plutil -insert ProgramArguments.2 -string "$slot/sing-box" "$stage/job.plist"
    plutil -insert ProgramArguments.3 -string "$slot/runtime.json" "$stage/job.plist"
    plutil -insert EnvironmentVariables -json '{}' "$stage/job.plist"
    plutil -insert EnvironmentVariables.LOCAL_PROXY_BUILD -string "$controller_hash $kernel_hash" "$stage/job.plist"
    plutil -lint "$stage/job.plist" >/dev/null
    chmod 644 "$stage/job.plist"
    # 在正式入口的同一目录准备文件，验收后的 rename 即使跨挂载部署也保持原子性。
    next_plist=$(mktemp "$plist.XXXXXX")
    install -m 644 "$stage/job.plist" "$next_plist"
    if "$loaded"; then unload || fail "原 TUN 服务未能停止"; fi
    rollback() {
        rc=$?; trap - EXIT
        if "$bundled" || running; then unload || fail "候选 TUN 卸载失败，备份位于 $stage"; fi
        if [ -n "$previous" ]; then
            start_slot "$previous" "$plist" && ready "$previous" || fail "原 TUN 恢复失败，已保留启动项"
            echo '已恢复上一次 TUN 配置及内核。' >&2
        fi
        if "$bundled"; then rm -f "$selector"; fi
        rm -rf "$slot"
        cleanup
        exit "$rc"
    }
    trap rollback EXIT
    mkdir -p "$slot"
    mv -f "$stage/sing-box" "$stage/local-proxy" "$stage/runtime.json" "$slot/"
    if [ -f "$stage/snapshot.json" ]; then
        mv "$stage/snapshot.json" "$slot/"
    fi
    if [ ! -f owner ]; then printf '%s\n' "$owner" > owner; fi
    # 先临时加载，验收成功才发布开机启动项。失败恢复仍由同一个后台任务完成。
    start_slot "$slot" "$stage/job.plist" || fail "launchd 未能启动独立 TUN 服务"
    ready "$slot" || fail "内核启动后控制端口未就绪"
    tun_ip=
    if [ "$(plutil -extract inbounds.1.type raw -o - "$slot/runtime.json" 2>/dev/null || :)" = tun ]; then
        prefix=$(plutil -extract inbounds.1.address.0 raw -o - "$slot/runtime.json")
        tun_ip=${prefix%/*}
        # 使用路由表验证网络接管，网站响应由用户单独选择。
        verify_route() {
            device=$(/sbin/route -n get "$1" "$2" | awk '$1 == "interface:" {print $2}')
            case "$device" in utun[0-9]*) ;; *) fail "TUN 路由经由其他接口 $device" ;; esac
            /sbin/ifconfig "$device" | awk -v ip="$tun_ip" '$1 == "inet" && $2 == ip {ok=1} END {exit !ok}' || fail '路由不属于当前 TUN'
        }
        families=ipv4
        verify_route -inet 1.1.1.1
        verify_route -inet 140.82.112.1
        if plutil -extract inbounds.1.address.1 raw -o - "$slot/runtime.json" >/dev/null 2>&1; then
            families=dual
            verify_route -inet6 2001:4860:4860::8888
        fi
        "$slot/local-proxy" service-check-routes "$families" || fail 'TUN 公网路由覆盖不完整'
    fi
    while [ "$#" -gt 0 ]; do
        probe=$1; url=$2; shift 2
        response=$(/usr/bin/curl -q --globoff --noproxy '*' --proto '=http,https' --connect-timeout 5 --max-time 15 \
            --silent --show-error --output /dev/null --write-out '%{http_code} %{remote_ip}' -- "$url") || fail "TUN ${probe}探测未能连接"
        code=${response%% *}
        case "$code" in 2??|3??) ;; *) fail "TUN ${probe}探测未通过（HTTP $code）" ;; esac
        if [ -n "$tun_ip" ]; then
            peer=${response#* }
            case "$peer" in *:*) family=-inet6 ;; *) family=-inet ;; esac
            verify_route "$family" "$peer"
        fi
    done
    mv -f "$next_plist" "$plist"
    if "$bundled"; then rm -f "$selector"; fi
    trap cleanup EXIT
    case "$previous" in
        "$dir/slot-a"|"$dir/slot-b") rm -rf "$previous" ;;
    esac
)
