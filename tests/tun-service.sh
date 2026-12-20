#!/bin/bash
# 在当前 GUI 域启动独立的 mixed 进程，验证系统服务使用的同一套部署逻辑。
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/scripts/dev-env.sh"
node --test "$root/tests/tun-close.mjs"
# shellcheck source=scripts/sing-box-job.sh
source "$root/scripts/sing-box-job.sh"
export PATH="/usr/bin:/bin:/usr/sbin:/sbin:$PATH"
export LC_ALL=C
uid=$(id -u)
domain="gui/$uid"
tmp=$(mktemp -d "$TMPDIR/tun.XXXXXX")
tmp=$(cd "$tmp" && pwd -P)
label="io.localproxy.test.$(/usr/bin/uuidgen)"
dir="$tmp/service"
plist="$tmp/$label.plist"
cleanup() {
    if [[ -n ${http_pid:-} ]]; then kill "$http_pid" 2>/dev/null || true; wait "$http_pid" 2>/dev/null || true; fi
    if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
    find "$tmp" -depth -delete
}
trap cleanup EXIT

kernel=$(brew --prefix sing-box)/bin/sing-box
cargo build --locked -p wayloom
controller="$CARGO_TARGET_DIR/debug/wayloom"
controller_hash=$(openssl dgst -sha256 < "$controller")
cp "$root/launchd/io.localproxy.singbox-tun.plist" "$tmp/template.plist"
plutil -replace Label -string "$label" "$tmp/template.plist"
python3 - "$tmp/template.plist" "$dir" <<'PY'
import pathlib, plistlib, sys
target = pathlib.Path(sys.argv[1])
job = plistlib.loads(target.read_bytes())
job["ProgramArguments"][0] = sys.argv[2] + "/local-proxy"
job["ProgramArguments"][2] = sys.argv[2] + "/sing-box"
job["ProgramArguments"][-1] = sys.argv[2] + "/runtime.json"
target.write_bytes(plistlib.dumps(job))
PY
plutil -replace WorkingDirectory -string "$dir" "$tmp/template.plist"
definition=$(cat "$tmp/template.plist")
# 单独的回环控制端口证明 launchd 启动的是本测试的内核。
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
jq -n --arg label "$label" --arg address "127.0.0.1:$port" '{
    inbounds: [{type:"mixed", listen:"127.0.0.1", listen_port:0}],
    experimental:{clash_api:{external_controller:$address, secret:$label}}
}' > "$tmp/config.json"
[[ $(ready_timeout "$tmp/config.json") == 7 ]]
jq '.route.rule_set = [{type:"inline",rules:[{domain:["remote.test"]}]},{type:"local"}]' "$tmp/config.json" > "$tmp/local-rules.json"
[[ $(ready_timeout "$tmp/local-rules.json") == 7 ]]
jq '.route.rule_set += [{type:"remote"}]' "$tmp/local-rules.json" > "$tmp/remote-rules.json"
[[ $(ready_timeout "$tmp/remote-rules.json") == 60 ]]
kernel_hash=$(openssl dgst -sha256 < "$kernel")
config_hash=$(openssl dgst -sha256 < "$tmp/config.json")
# 参数由子 shell 读取。
# shellcheck disable=SC2016
job=(/usr/bin/lockf -k -t 30 "$tmp/control.lock" /bin/sh -c
    '. "$1"; shift; manage_job "$@"' local-proxy-test "$root/scripts/sing-box-job.sh"
    "$domain" "$label" "$dir" "$plist")

if "${job[@]}" start "$uid" "$kernel" "$kernel_hash" "$tmp/config.json" invalid "$definition" "$controller" "$controller_hash" > "$tmp/rejected" 2>&1; then
    fail "配置摘要不匹配时不应加载服务"
fi
grep -q '安装输入发生变化' "$tmp/rejected"
test ! -e "$plist"

"${job[@]}" start "$uid" "$kernel" "$kernel_hash" "$tmp/config.json" "$config_hash" "$definition" "$controller" "$controller_hash"
ready=false
for ((i=0; i<50; i++)); do
    if curl --disable --noproxy '*' -fsS --max-time 1 -H "Authorization: Bearer $label" "http://127.0.0.1:$port/version" > "$tmp/version" 2>/dev/null; then
        ready=true; break
    fi
    sleep 0.1
done
if [[ $ready != true ]]; then
    launchctl print "$domain/$label" | awk '/state =|program =|last exit code =/'
    [[ ! -f "$dir/service.log" ]] || tail -20 "$dir/service.log" >&2
    fail "隔离测试服务未就绪"
fi
jq -e '.version | contains("sing-box")' "$tmp/version" > /dev/null
active_config() { plutil -extract ProgramArguments.3 raw "$plist"; }
original_config=$(active_config)
test "$(stat -f %Lp "$original_config")" = 600
# 用本机真实 HTTP 服务验收候选，再让同一服务返回 404，验证能恢复已验收的配置。
python3 -u -m http.server 0 --bind 127.0.0.1 --directory "$tmp" >"$tmp/http.log" 2>&1 &
http_pid=$!
for ((i=0; i<50; i++)); do
    http_port=$(sed -nE 's/.*port ([0-9]+).*/\1/p' "$tmp/http.log" | head -1)
    [[ -n $http_port ]] && break
    sleep 0.1
done
[[ -n $http_port ]] || fail '隔离 HTTP 服务未监听'
ok="http://127.0.0.1:$http_port/config.json"
candidate=("$uid" "$kernel" "$kernel_hash" "$tmp/config.json" "$config_hash" "$definition" "$controller" "$controller_hash")
# 探测期间正式启动项及其当前引用的配置都必须可读。
"${job[@]}" replace "${candidate[@]}" 公司内网 "http://127.0.0.1:$http_port/${plist##*/}?company" \
    国外 "http://127.0.0.1:$http_port/${original_config#"$tmp"/}?overseas" 国内 "$ok?domestic" 其他 "$ok?fallback"
for category in company overseas domestic fallback; do
    grep -Fq "?$category HTTP/" "$tmp/http.log"
done
[[ $(active_config) != "$original_config" ]]
jq '.log.level="debug"' "$tmp/config.json" >"$tmp/candidate.json"
candidate[3]="$tmp/candidate.json"
candidate[4]=$(openssl dgst -sha256 < "$tmp/candidate.json")
if "${job[@]}" replace "${candidate[@]}" 公司内网 "$ok" 国外 "$ok" 国内 "$ok" 其他 "http://127.0.0.1:$http_port/missing" >"$tmp/rejected" 2>&1; then
    fail '公网探测失败时不应接受新配置'
fi
grep -q '已恢复上一次 TUN 配置' "$tmp/rejected"
grep -q '其他探测未通过（HTTP 404）' "$tmp/rejected"
cmp "$(active_config)" "$tmp/config.json"
"${job[@]}" suspend "$uid"
test -r "$(active_config)"
if launchctl print "$domain/$label" >/dev/null 2>&1; then fail "旧任务仍在运行"; fi
"${job[@]}" resume "$uid"
"$controller" service-ready "$domain/$label" "$(active_config)"
"${job[@]}" logs "$uid" > "$tmp/logs"
"${job[@]}" stop "$uid"
"${job[@]}" stop "$uid"
test ! -e "$plist" && test ! -e "$dir/runtime.json"
if launchctl print "$domain/$label" > /dev/null 2>&1; then fail "测试服务仍然存在"; fi
# 该保留地址未分配给本机，可通过静态校验，但真实内核无法在它上面监听。
jq '.inbounds[0].listen="192.0.2.10"' "$tmp/config.json" > "$tmp/unavailable.json"
bad_hash=$(openssl dgst -sha256 < "$tmp/unavailable.json")
if "${job[@]}" start "$uid" "$kernel" "$kernel_hash" "$tmp/unavailable.json" "$bad_hash" "$definition" "$controller" "$controller_hash" > "$tmp/rejected" 2>&1; then
    fail "新内核未就绪时不应保留服务"
fi
grep -q '控制端口未就绪' "$tmp/rejected"
test ! -e "$plist" && test ! -e "$dir/runtime.json"
if launchctl print "$domain/$label" > /dev/null 2>&1; then fail "回滚后测试服务仍然存在"; fi
# 运行中删除测试账户缓存，核对同一个内核继续转发本机 HTTP。
test_home="$tmp/mixed-user"
state="$test_home/.wayloom/config/service"
work="$test_home/.wayloom/run/sing-box"
cache="$test_home/.wayloom/cache"
mkdir -p "$state" "$cache/sing-box"
proxy_port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
jq --argjson port "$proxy_port" '.inbounds[0].listen_port=$port | .experimental.cache_file.enabled=true' "$tmp/config.json" >"$state/runtime.json"
# 使用已发布的 LaunchAgent 参数和 WorkingDirectory，覆盖原位升级后的两次启动。
python3 - "$plist" "$label" "$controller" "$kernel" "$state" "$cache/sing-box" "$test_home" <<'PY'
import pathlib, plistlib, sys
plist, label, cli, kernel, state, work, home = sys.argv[1:]
job = {"Label": label, "ProgramArguments": [cli, "service-mixed-run", kernel, state + "/runtime.json", work],
       "EnvironmentVariables": {"HOME": home},
       "WorkingDirectory": state, "RunAtLoad": True}
pathlib.Path(plist).write_bytes(plistlib.dumps(job))
PY
kernel_pid() {
    launchctl print "$domain/$label" | awk '!found && $1 == "pid" && $2 == "=" && $3 ~ /^[1-9][0-9]*$/ {print $3; found=1}'
}
for launch in 1 2; do
    launchctl bootstrap "$domain" "$plist"
    for ((i=0; i<50; i++)); do
        if "$controller" service-ready "$domain/$label" "$state/runtime.json" >/dev/null 2>&1; then break; fi
        sleep 0.1
    done
    "$controller" service-ready "$domain/$label" "$state/runtime.json"
    mkdir -p "$cache/tmp"
    pid=$(kernel_pid)
    test -n "$pid" || fail "未取得清缓存前的内核 PID"
    rm -r "$cache"
    curl -fsS --max-time 5 --noproxy '' --proxy "http://127.0.0.1:$proxy_port" "$ok" | cmp - "$tmp/config.json"
    kill -0 "$pid"
    current_pid=$(kernel_pid)
    test "$current_pid" = "$pid" || fail "清缓存后内核 PID 改变"
    test -f "$test_home/.wayloom/run/sing-box/cache.db"
    launchctl bootout "$domain/$label"
    for ((i=0; i<60; i++)); do
        if ! launchctl print "$domain/$label" >/dev/null 2>&1; then break; fi
        sleep 0.1
    done
    if launchctl print "$domain/$label" >/dev/null 2>&1; then fail "mixed 仍在卸载"; fi
done
echo '隔离 launchd 验收通过，覆盖内核就绪、失败恢复和清缓存后重启 mixed。'
