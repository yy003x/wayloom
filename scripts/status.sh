#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/corplink/common.sh"
source "$root/scripts/colima.sh"
source "$root/scripts/sing-box-cli.sh"
select_proxy_cli status
if [[ -n $cli ]]; then
    "$cli" status
else
    echo 'sing-box 管理端尚未构建。'
fi

if launchctl print "gui/$(id -u)/local-proxy.corplink" >/dev/null 2>&1; then
    echo '登录守护：已加载'
else
    echo '登录守护：未加载'
fi
if [[ -f $settings/colima-paused ]]; then
    echo '自动恢复：已暂停（Colima 已主动停止）'
elif desired; then
    echo '代理运行意图：启用'
elif [[ -f $settings/stopped ]]; then
    echo '代理运行意图：主动停止'
else
    echo '代理运行意图：尚未启用'
fi

check_original_container
vm=$(profile_state) || fail '无法查询 Colima default 状态。'
echo "Colima default：$vm"
if [[ $vm != Running ]]; then
    echo 'Docker 和飞连代理：不可用（Colima 未运行）'
    exit 0
fi
id=$(managed_id) || fail 'Docker：无法查询 colima context 的容器。'
echo 'Docker：可连接'
if [[ -z $id ]]; then echo '飞连容器：尚未创建'; exit 0; fi

details=$(dc inspect -f '{{.State.Status}} {{.RestartCount}} {{.State.OOMKilled}}' "$id")
read -r state restarts oom <<<"$details"
printf '飞连容器 %s：%s，重启次数：%s，OOM：%s\n' "$name" "$state" "$restarts" "$oom"
probe_count=$(dc inspect -f '{{json .Config.Env}}' "$id" | jq -er '
    [.[] | select(startswith("FEILIAN_PROBE_URLS=")) | ltrimstr("FEILIAN_PROBE_URLS=") | scan("\\S+")] | length')
if [[ $probe_count == 0 ]]; then
    echo '容器业务探测：未配置。可用 make corplink start PROBE_URLS="https://公司地址/" 启用。'
else
    echo "容器业务探测：已配置 $probe_count 个地址"
fi
if [[ $state != running ]]; then exit 0; fi
dc stats --no-stream --format 'CPU：{{.CPUPerc}}，内存：{{.MemUsage}}' "$id"
address=$(dc port "$id" 1080/tcp)
echo "SOCKS5 映射：$address"
state=$(auth_state) || state=unavailable
echo "授权状态：$state"
if [[ $state == ready ]]; then
    curl --disable --noproxy '*' -fsS --max-time 3 "$auth_url/metrics" |
        awk '/^(data_probe_failures|handshake_age_seconds|rx_bytes|tx_bytes) /'
fi
