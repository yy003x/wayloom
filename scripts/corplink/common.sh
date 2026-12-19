#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
if [[ ! -f $HOME/.wayloom/.storage-v2 && -d $HOME/.config/wayloom && ! $HOME/.config/wayloom -ef $HOME/.wayloom/config &&
      ( -z ${CORPLINK_STATE_DIR:-} || ${CORPLINK_DATA_DIR:-$HOME/.wayloom/corplink/data} == "$HOME/.wayloom/corplink/data" ) ]]; then
    if [[ -x $root/../../Helpers/wayloom ]]; then
        "$root/../../Helpers/wayloom" init-storage
    else
        (cd "$root" && /bin/bash scripts/dev-env.sh cargo run --quiet --locked -p wayloom -- init-storage)
    fi
fi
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
name=local-proxy-corplink
auth_url=http://127.0.0.1:18080
umask 077

fail() { echo "$*" >&2; exit 1; }
docker_context=colima
bounded_command() { /usr/bin/perl "$root/scripts/corplink/bounded-command.pl" 3 "$@"; }

# 首次进入启动命令时记住停止代次，等待锁、导入镜像及嵌套脚本都沿用同一次请求。
generation_file="${CORPLINK_STATE_DIR:-$docker_root}/force-stop-generation"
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
        # 若停止发生在 compose up 或写 enabled 的瞬间，仍由原持锁者收回副作用。
        trap 'if ! check_start; then /bin/bash "$root/scripts/corplink/stack.sh" --locked force-stop; exit 1; fi' EXIT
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
    local lock="$settings/service.lock"
    if [[ $settings == "$HOME/.wayloom/corplink/state" ]]; then lock="$docker_root/service.lock"; fi
    /usr/bin/lockf -k "$lock" /bin/bash "$@"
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

legacy_environment() {
    COLIMA_HOME="$HOME/.colima" LIMA_HOME="$HOME/.colima/_lima" COLIMA_CACHE_HOME="$HOME/.cache/colima" \
        DOCKER_CONFIG="$WAYLOOM_CALLER_DOCKER_CONFIG" "$@"
}
legacy_colima() { legacy_environment colima "$@"; }

# 升级前仍在旧实例运行的代理占用相同的宿主端口，不能把专用实例的空状态报为已停止。
check_legacy_proxy() {
    local socket="$HOME/.colima/default/docker.sock" state id mount
    local legacy_data="$HOME/.config/wayloom/corplink"
    local client=(docker --host "unix://$socket")
    local list=(colima list --json) stop=(stop)
    [[ -S $socket && ! $socket -ef $COLIMA_HOME/default/docker.sock ]] || return 0
    if [[ ${1:-} == force-stop ]]; then
        client=(bounded_command "${client[@]}")
        list=(bounded_command "${list[@]}")
        stop=(stop --timeout 0)
    fi
    state=$(legacy_environment "${list[@]}" | jq -rs 'map(select(.name=="default")) | .[0].status // "Absent"') || return 1
    [[ $state == Running ]] || return 0
    id=$("${client[@]}" ps -q --filter "name=^/${name}$" \
        --filter label=com.docker.compose.project=local-proxy --filter label=com.docker.compose.service=corplink) || return 1
    [[ -n $id ]] || return 0
    [[ ${1:-} == stop || ${1:-} == force-stop ]] || fail 'Colima default 实例中的飞连仍在运行。请先执行 make corplink stop 或在启动它的面板中停止飞连。'
    mount=$("${client[@]}" inspect -f '{{range .Mounts}}{{if and (eq .Type "bind") (eq .Destination "/data")}}{{.Source}}{{end}}{{end}}' "$id") || return 1
    [[ $mount -ef $legacy_data || $mount -ef $CORPLINK_DATA_DIR ]] || fail '飞连容器使用其他数据目录，请在启动它的面板中停止。'
    "${client[@]}" "${stop[@]}" "$id" >/dev/null
}

# 旧虚拟机可能运行其他项目。只从已运行的旧来宾传送当前企业引用的一份凭据。
import_login_password() {
    local id=$1 company=$2 legacy="$HOME/.config/wayloom/corplink/config.json" state present legacy_id
    [[ -f $legacy && -d $HOME/.colima/_lima/colima ]] || return 0
    [[ $CORPLINK_DATA_DIR == "$HOME/.wayloom/corplink/data" ]] || return 0
    present=$(colima ssh --profile default -- sudo -n sh -ec 'if test -s "$1"; then echo yes; else echo no; fi' \
        sh "/var/lib/wayloom/corplink-login/$id" </dev/null) || return 1
    if [[ $present == yes ]]; then return 0; fi
    [[ $present == no ]] || fail '无法确认专用实例中的飞连凭据。'
    legacy_id=$(password_id "$legacy") || fail '旧飞连配置无效，无法确认凭据归属。'
    [[ $legacy_id == "$id" ]] || return 0
    state=$(legacy_colima list --json | jq -rs 'map(select(.name=="default")) | .[0].status // "Absent"') || return 1
    [[ $state == Running ]] || fail '旧来宾未运行。可在飞连设置重新填写密码，或自行启动旧实例后重试以沿用已保存的密码。'
    legacy_colima ssh --profile default -- sudo -n cat "/var/lib/wayloom/corplink-login/$id" </dev/null |
        jq -ces --arg company "$company" 'select(length==1) | .[0] | select(.company==$company)' |
        store_password "$company" "$id" || fail '未能导入旧飞连凭据。请在飞连设置重新填写密码。'
}

# 密码只经管道进入虚拟机。文件独占创建，且在配置原子切换前不会挂载给飞连。
store_password() {
    jq -ces --arg company "$1" '
        select(length==1) | .[0] |
        select((.username | type=="string" and test("\\S")) and (.password | type=="string" and length>0)) |
        {company:$company,username,password}' |
        colima ssh --profile default -- sudo -n sh -ec '
            umask 077
            dir=/var/lib/wayloom/corplink-login
            mkdir -p "$dir"
            tmp=$(mktemp "$dir/.login.XXXXXX")
            trap '\''rm -f "$tmp"'\'' EXIT
            cat > "$tmp"
            test -s "$tmp"
            ln "$tmp" "$dir/$1"
        ' sh "$2"
}

forget_password() {
    colima ssh --profile default -- sudo -n rm -f "/var/lib/wayloom/corplink-login/$1" </dev/null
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
        store_password "$company" "$new_id" || fail '无法保存账号密码，请检查输入和 Colima 虚拟机。'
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
