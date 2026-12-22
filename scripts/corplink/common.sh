#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
source "$root/scripts/corplink/environment.sh"
use_colima_environment
# 源码始终使用本次检出的服务脚本。已安装 App 只提供可复用的工具和镜像。
runtime_assets="$root"
if [[ ! -d $root/bin ]]; then
    for app in /Applications/Wayloom.app "$HOME/Applications/Wayloom.app"; do
        bundle="$app/Contents/Resources/corplink"
        if [[ -d $bundle/bin && -f $bundle/image.id ]]; then runtime_assets="$bundle"; break; fi
    done
fi
if [[ -d $runtime_assets/bin && ${PATH%%:*} != "$runtime_assets/bin" ]]; then
    export PATH="$runtime_assets/bin:${PATH:-/usr/bin:/bin}"
fi
export CORPLINK_DATA_DIR="${CORPLINK_DATA_DIR:-$HOME/.wayloom/corplink/data}"
control="${CORPLINK_STATE_DIR:-$HOME/.wayloom/corplink/cache}"
settings="${CORPLINK_STATE_DIR:-$HOME/.wayloom/corplink/state}"
docker_state_dir=$settings
if [[ $settings == "$HOME/.wayloom/corplink/state" ]]; then docker_state_dir=$docker_root; fi
name=local-proxy-corplink
auth_url=http://127.0.0.1:18080
umask 077

fail() { echo "$*" >&2; exit 1; }
docker_context=colima
login_guest=(colima ssh --profile default -- sudo -n)
bounded_command() { /usr/bin/perl "$root/scripts/corplink/bounded-command.pl" 3 "$@"; }

# 原实例可能同时运行其他项目，只核对当前项目的容器，不改动该实例。
check_original_container() {
    local socket="$HOME/.colima/default/docker.sock" vm id
    if [[ ! -S $socket ]]; then
        [[ -d $HOME/.colima/default || -d $HOME/.colima/_lima/colima ]] || return 0
        vm=$(COLIMA_HOME="$HOME/.colima" LIMA_HOME="$HOME/.colima/_lima" \
            bounded_command colima list --json | jq -rs 'map(select(.name=="default")) | .[0].status // "Absent"') || vm=Unknown
        case "$vm" in Stopped|Absent) return 0 ;; esac
        echo "原 Colima 实例状态为 ${vm}，无法确认其中的飞连已停止。" >&2
        return 1
    fi
    [[ ! $socket -ef $COLIMA_HOME/default/docker.sock ]] || return 0
    if ! id=$(bounded_command docker --host "unix://$socket" ps -q \
        --filter "name=^/${name}$" --filter label=com.docker.compose.project=local-proxy \
        --filter label=com.docker.compose.service=corplink); then
        echo "无法确认原 Colima 实例的飞连是否已停止，请检查 ${socket}。" >&2
        return 1
    fi
    if [[ -n $id ]]; then
        echo "原 Colima default 实例中的飞连仍在运行，请在该实例中停止 ${name}。" >&2
        return 1
    fi
}

# 首次进入启动命令时记住停止代次，等待锁、导入镜像及嵌套脚本都沿用同一次请求。
generation_file="${CORPLINK_STATE_DIR:-$docker_root}/force-stop-generation"
owns_start_guard=''
pending_login=''
stop_generation() {
    if [[ -f $generation_file ]]; then cat "$generation_file"; else printf '0'; fi
}
remember_start() {
    if [[ -z ${WAYLOOM_START_GENERATION:-} ]]; then
        WAYLOOM_START_GENERATION=$(stop_generation) || return
        export WAYLOOM_START_GENERATION
    fi
}
check_start() {
    local current
    [[ -n ${WAYLOOM_START_GENERATION:-} ]] || return 0
    current=$(stop_generation) || return
    [[ $current == "$WAYLOOM_START_GENERATION" ]] || { echo '启动期间已请求强制停止。' >&2; return 1; }
}
guard_start() {
    check_start || return 1
    if [[ -z ${WAYLOOM_START_GUARDED:-} ]]; then
        export WAYLOOM_START_GUARDED=1
        owns_start_guard=1
    fi
    # 嵌套的 service.sh 负责自己投递的凭据，强制停止仍由最外层持锁进程处理。
    trap 'finish_start "$?"' EXIT
}
finish_start() {
    local rc=$1
    if [[ ${owns_start_guard:-} == 1 ]] && ! check_start; then
        /bin/bash "$root/scripts/corplink/stack.sh" --locked force-stop
        exit 1
    fi
    if [[ $rc != 0 && -n ${pending_login:-} ]]; then
        clear_unused_login "$pending_login" || echo '启动失败，未能确认临时凭据已清理。' >&2
    fi
}
dc() { docker --context "$docker_context" "$@"; }
compose_file() {
    local file=$1
    shift
    if [[ -x $runtime_assets/bin/docker-compose ]]; then
        DOCKER_CONTEXT="$docker_context" "$runtime_assets/bin/docker-compose" -f "$file" "$@"
    elif dc compose version >/dev/null 2>&1; then
        dc compose -f "$file" "$@"
    else
        DOCKER_CONTEXT="$docker_context" docker-compose -f "$file" "$@"
    fi
}
compose() (
    local options=()
    if [[ -n ${CORPLINK_PASSWORD_ID:-} ]]; then
        options=(-f "$root/scripts/corplink/compose.password.yaml")
    fi
    if [[ -f $settings/probe-urls ]]; then
        CORPLINK_PROBES=$(cat "$settings/probe-urls")
        export CORPLINK_PROBES
    fi
    compose_file "$root/compose.yaml" ${options[@]+"${options[@]}"} "$@"
)
locked() {
    mkdir -p "$control" "$settings"
    /usr/bin/lockf -k "$docker_state_dir/service.lock" /bin/bash "$@"
}
auth_state() { curl --disable --noproxy '*' -fsS --connect-timeout 1 --max-time 2 "$auth_url/auth-status" 2>/dev/null; }
desired() { [[ -f $settings/enabled && ! -f $settings/colima-paused ]]; }
managed_id() {
    dc ps -aq --filter "name=^/${name}$" --filter label=com.docker.compose.project=local-proxy --filter label=com.docker.compose.service=corplink
}
stop_managed_if_running() {
    local id running
    id=$(managed_id) || return
    if [[ -n $id ]]; then
        running=$(dc inspect -f '{{.State.Running}}' "$id") || return
        if [[ $running == true ]]; then dc stop "$id" >/dev/null; fi
    fi
}

company_files() {
    local operation=$1 company=$2 key slot active saved src dst tmp
    key=$(printf '%s' "$company" | /usr/bin/shasum -a 256) || return
    slot="$settings/companies/${key%% *}"
    for active in "$settings/probe-urls" "$CORPLINK_DATA_DIR/control-ca.pem"; do
        saved="$slot/${active##*/}"
        if [[ $operation == store ]]; then src=$active; dst=$saved; else src=$saved; dst=$active; fi
        [[ -e $src || -L $src ]] || continue
        [[ -f $src && ! -d $dst ]] || fail "企业设置文件无效：$src"
        # 恢复中断时优先保留用户已为当前企业重新填写的内容。
        if [[ $operation == restore && -f $dst ]]; then rm -f "$src" || return; continue; fi
        mkdir -p "${dst%/*}" || return
        tmp=$(mktemp "${dst%/*}/.company-file.XXXXXX") || return
        if ! cat "$src" >"$tmp" || ! mv -f "$tmp" "$dst"; then
            rm -f "$tmp"
            return 1
        fi
        rm -f "$src" || return
    done
}

password_id() {
    jq -ers 'select(length==1) | .[0] | select(type=="object" and (.company_name | type=="string" and test("\\S"))) |
        if has("wayloom_password_id") then
        .wayloom_password_id | select(type=="string" and test("^[A-F0-9a-f]{8}(-[A-F0-9a-f]{4}){3}-[A-F0-9a-f]{12}$"))
        else "" end' "$1"
}

login_keychain() (
    if [[ -d $runtime_assets/bin && -x $runtime_assets/../../Helpers/wayloom-keychain ]]; then
        "$runtime_assets/../../Helpers/wayloom-keychain" "$@"
    elif [[ -f $root/scripts/corplink/keychain.swift ]]; then
        # 源码启动也使用独立可执行文件，不向通用 Swift 解释器授权。
        source "$root/scripts/dev-env.sh" || exit 1
        local helper="$LOCAL_PROXY_WORK_DIR/wayloom-keychain"
        if [[ ! -x $helper || $root/scripts/corplink/keychain.swift -nt $helper ||
              $root/scripts/corplink/keychain-main.swift -nt $helper ]]; then
            xcrun --sdk macosx swiftc -parse-as-library "$root"/scripts/corplink/{keychain,keychain-main}.swift \
                -o "$helper" </dev/null || exit 1
        fi
        "$helper" "$@"
    else
        fail '缺少飞连钥匙串工具，请检查 Wayloom 安装。'
    fi
)

store_password() {
    jq -ces --arg company "$1" '
        select(length==1) | .[0] |
        select((.username | type=="string" and test("\\S")) and (.password | type=="string" and length>0)) |
        {company:$company,username,password}' |
        login_keychain store "$2"
}

prepare_login() {
    local id=$1 company=$2 rc
    [[ -n $id ]] || return 0
    # 仅当钥匙串明确不存在此项时迁移。锁定、拒绝访问时保留现场。
    pending_login=$id
    printf '%s' "$company" | login_keychain deliver "$id" || {
        rc=$?
        [[ $rc == 44 ]] || return "$rc"
        "${login_guest[@]}" cat "/var/lib/wayloom/corplink-login/$id" </dev/null |
            jq -ce --arg company "$company" 'select(.company==$company)' |
            store_password "$company" "$id" || fail '旧飞连密码迁移失败，请重新配置登录。'
        printf '%s' "$company" | login_keychain deliver "$id"
    }
}

clear_runtime_login() {
    local conf="$CORPLINK_DATA_DIR/config.json" id=${1:-}
    if [[ -z $id ]]; then
        [[ -f $conf ]] || return 0
        id=$(password_id "$conf") || { echo '无法读取登录配置，未清理临时凭据。' >&2; return 1; }
    fi
    [[ -n $id ]] || return 0
    bounded_command "${login_guest[@]}" rm -f "/run/wayloom/corplink-login/$id" </dev/null ||
        { echo '未能删除飞连临时凭据。' >&2; return 1; }
}

clear_unused_login() {
    local id=$1 container mounts
    container=$(managed_id) || return 1
    if [[ -n $container ]]; then
        # 回滚可能已恢复原镜像。运行中或正在重启的容器仍要使用绑定挂载。
        mounts=$(dc inspect --format '{{if or .State.Running .State.Restarting}}{{range .Mounts}}{{println .Source}}{{end}}{{end}}' "$container") || return 1
        if grep -Fxq "/run/wayloom/corplink-login/$id" <<<"$mounts"; then return 0; fi
    fi
    clear_runtime_login "$id"
}

stop_corplink() {
    local scope=$1 vm running cleanup=0
    rm -f "$settings/enabled" "$control/misses"
    touch "$settings/stopped"
    vm=$(profile_state)
    case "$vm" in
        Running)
            stop_managed_if_running
            clear_runtime_login || cleanup=1 ;;
        Stopped|Absent) ;;
        *) fail "无法确认专用 Colima 实例状态：$vm" ;;
    esac
    if [[ $scope == stack ]]; then
        if [[ $vm == Running ]]; then running=$(dc ps -q); else running=''; fi
        if [[ -z $running ]]; then
            # 关闭空闲来宾会一并释放 tmpfs，不能被配置损坏或 SSH 超时阻断。
            touch "$settings/colima-paused"
            stop_colima
            cleanup=0
        else
            echo 'Colima 仍有其他容器运行，已保留虚拟机。'
        fi
    fi
    check_original_container
    [[ $cleanup == 0 ]] || fail '飞连已停止，虚拟机仍在运行，临时凭据清理失败。'
    echo '飞连代理已停止。'
}

forget_password() {
    login_keychain delete "$1" &&
        "${login_guest[@]}" rm -f "/var/lib/wayloom/corplink-login/$1" "/run/wayloom/corplink-login/$1" </dev/null
}

queue_password_cleanup() {
    mkdir -p "$settings/pending-passwords" && touch "$settings/pending-passwords/$1"
}

retry_password_cleanup() {
    local conf="$CORPLINK_DATA_DIR/config.json" active='' marker id
    [[ -d $settings/pending-passwords ]] || return 0
    if [[ -f $conf ]]; then active=$(password_id "$conf") || return 1; fi
    for marker in "$settings/pending-passwords/"*; do
        [[ -f $marker ]] || continue
        id=${marker##*/}
        [[ $id =~ ^[[:xdigit:]]{8}(-[[:xdigit:]]{4}){3}-[[:xdigit:]]{12}$ ]] || return 1
        if [[ $id == "$active" ]] || forget_password "$id"; then
            rm -f "$marker" || return 1
        else
            echo '旧飞连凭据仍待清理，下次启动会重试。' >&2
        fi
    done
}

# 同一企业保留门户和信任策略，切换企业时只继承本机网络偏好。
configure_company() (
    local company=$1 operation=${2:-init} conf="$CORPLINK_DATA_DIR/config.json" stage interface cookie previous=''
    local method=${3:-tps} new_id='' old_id=''
    [[ $company =~ [^[:space:]] && ! $company =~ [[:cntrl:]] ]] || fail '请输入一行飞连企业识别码。'
    [[ $method == tps || $method == password ]] || fail '未知飞连登录方式。'
    stage=$(mktemp -d "$CORPLINK_DATA_DIR/.company.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    if [[ -f $conf ]]; then
        old_id=$(password_id "$conf")
        previous=$(jq -er '.company_name' "$conf")
        jq --slurpfile defaults "$root/config/corplink.example.json" --arg company "$company" '
            (["interface_name", "device_name", "socks5_listen", "socks5_username", "socks5_password",
              "route_mode", "force_protocol", "vpn_select_strategy", "vpn_additional_routes",
              "vpn_additional_domains", "vpn_allowed_routes", "vpn_disallowed_routes"] +
             (if .company_name==$company then ["server","directory_gateway_tls"] else [] end)) as $local |
            $defaults[0] + with_entries(select(.value != null and (.key as $k | $local | index($k) != null)))
            + {company_name:$company}' "$conf" >"$stage/config.json"
    else
        jq --arg company "$company" '.company_name=$company' "$root/config/corplink.example.json" >"$stage/config.json"
    fi
    interface=$(jq -er '.interface_name | if . == null or . == "" then "corplink" else . end' "$stage/config.json")
    [[ $interface != */* ]] || fail '飞连接口名称无效。'
    cookie="$CORPLINK_DATA_DIR/${interface}_cookies.json"
    [[ ! -e $cookie || -f $cookie ]] || fail '飞连会话文件无效。'
    if [[ $method == password ]]; then
        new_id=$(uuidgen)
        queue_password_cleanup "$new_id"
        store_password "$company" "$new_id" || fail '无法保存账号密码，请检查输入和登录钥匙串。'
        jq --arg id "$new_id" '.wayloom_password_id=$id' "$stage/config.json" >"$stage/password-config"
        mv "$stage/password-config" "$stage/config.json"
    fi
    if [[ $operation == reconfigure ]]; then stop_managed_if_running || exit 1; fi
    if [[ -n $old_id ]]; then queue_password_cleanup "$old_id"; fi
    # 先移走旧企业的探测地址和受信 CA。即使进程此时退出，新配置也不可能加载旧企业的文件。
    if [[ -f $conf && $previous != "$company" ]]; then company_files store "$previous" || exit 1; fi
    # 先使旧会话失效，再原子切换企业，避免重新启动时向新企业发送旧 cookie。
    if [[ -e $cookie ]]; then
        mv "$cookie" "$stage/cookie"
    fi
    if ! mv "$stage/config.json" "$conf"; then
        if [[ -f $stage/cookie ]] && ! mv "$stage/cookie" "$cookie"; then
            trap - EXIT
            fail "企业配置未切换，原会话备份保留于 $stage。"
        fi
        fail '无法保存飞连企业配置。'
    fi
    retry_password_cleanup
    company_files restore "$company"
)
