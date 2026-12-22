#!/bin/bash
# 完整进程级恢复测试：feilian-cli 标准握手标识测试构建 + 模拟控制面 + 内核 WireGuard 网关。
# 切断网关出口后，客户端应在最后一次握手后 240–255 秒内以 110 退出；Docker 按
# restart 策略重建，恢复出口后重新握手并提供 SOCKS5 服务。只使用本轮创建的
# 临时网络与容器，结束即删除；不接触线上容器、镜像标签或 Colima 全局配置。
set -euo pipefail
source "$(dirname "$0")/../scripts/dev-env.sh"
source "$(dirname "$0")/../scripts/corplink/build-context.sh"
prepare_build_context
image=local-proxy/corplink:recovery
info() { echo "$*"; }
die() { echo "$*" >&2; exit 1; }
suffix=$(uuidgen)
net=local-proxy-it-$suffix
gw=local-proxy-it-gw-$suffix
client=local-proxy-it-client-$suffix
state=$(mktemp -d "$TMPDIR/recovery.XXXXXX")
die_log=$state/die.log
events=
network_id=
volume=
gateway_id=
client_id=
cleanup() {
    [[ -n ${events:-} ]] && kill "$events" >/dev/null 2>&1 || true
    if [[ -n $client_id ]]; then docker rm -f "$client_id" >/dev/null; fi
    if [[ -n $gateway_id ]]; then docker rm -f "$gateway_id" >/dev/null; fi
    if [[ -n $volume ]]; then docker volume rm "$volume" >/dev/null; fi
    if [[ -n $network_id ]]; then docker network rm "$network_id" >/dev/null; fi
    /bin/rm -rf "$state"
}
trap cleanup EXIT

network_id=$(docker network create --internal "$net")
# 网关持有 tmpfs 卷以便客户端重启后复用登录态，无需 Colima 共享宿主机 /tmp。
volume=$(docker volume create --driver local --opt type=tmpfs --opt device=tmpfs --opt o=size=4m,mode=0700 "local-proxy-it-$suffix")
gateway_id=$(docker run -d --name "$gw" --network "$net" --cap-drop ALL --cap-add NET_ADMIN \
    -v "$volume:/data" --device /dev/net/tun "$image" sleep infinity)
gw_ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$gw")
gw_key=$(docker exec "$gw" wg genkey)
client_key=$(docker exec "$gw" wg genkey)
gw_pub=$(printf '%s\n' "$gw_key" | docker exec -i "$gw" wg pubkey)
client_pub=$(printf '%s\n' "$client_key" | docker exec -i "$gw" wg pubkey)
docker exec -e GW_KEY="$gw_key" -e CLIENT_PUB="$client_pub" "$gw" feilian-it-gateway

# 两个用例使用同一个隧道地址，按顺序在独立的客户端网络栈中执行。
for scenario in tunnel_through_kernel_wireguard_gateway central_nat_through_kernel_wireguard_gateway; do
    docker run --rm --network "$net" --cap-drop ALL --cap-add NET_ADMIN --device /dev/net/tun \
        --memory 256m --memory-swap 256m \
        -e FEILIAN_IT_TRANSPORT=tcp -e FEILIAN_IT_GATEWAY="$gw_ip" \
        -e FEILIAN_IT_GATEWAY_PUB="$gw_pub" -e FEILIAN_IT_CLIENT_KEY="$client_key" \
        "$image" feilian-it-tests --ignored --exact "$scenario"
done

# 模拟控制面与网关同容器；节点地址就是网关地址。
docker exec -d "$gw" sh -c \
    "feilian-testkit mock-api 0.0.0.0:18081 '$gw_ip' 51820 '$gw_pub' >/tmp/mock.log 2>&1"
for _ in $(seq 1 30); do
    docker exec "$gw" feilian-testkit http-get 127.0.0.1:18081 127.0.0.1:18081 /api/vpn/list \
        >/dev/null 2>&1 && break
    sleep 0.5
done
docker exec "$gw" feilian-testkit http-get 127.0.0.1:18081 127.0.0.1:18081 /api/vpn/list \
    >/dev/null 2>&1 || die "模拟控制面未启动：$(docker exec "$gw" cat /tmp/mock.log 2>&1)"

jq -n --arg server "http://$gw_ip:18081" \
    --arg key "$(printf '%s' "$client_key")" \
    --arg pub "$client_pub" '{
    company_name: "integration", server: $server, platform: "lark", state: "Login",
    device_name: "process-test", interface_name: "corplink", route_mode: "split",
    vpn_select_strategy: "default", socks5_listen: "0.0.0.0:1080",
    private_key: $key, public_key: $pub
}' >"$state/config.json"
chmod 600 "$state/config.json"
# Docker cp 可能保留 macOS 的 UID；在测试卷内按生产容器的身份创建 0600 配置。
put_config() {
    docker exec -i "$gw" sh -c 'umask 077; cat > "$1"' sh "$2" < "$1"
}
put_config "$state/config.json" /data/config.json

# 与 Mac 面板相同的只读凭据挂载，测试配置只保存本轮凭据编号。
saved_login() {
    local dir=$1 password=$2
    docker exec "$gw" mkdir -p -m 700 "/data/$dir/secrets"
    jq -n --arg password "$password" '{company:"integration",username:"it@example.com",password:$password}' |
        docker exec -i "$gw" sh -ec 'umask 077; cat > "$1"' sh "/data/$dir/secrets/wayloom-corplink"
    jq --arg id "$suffix" '.wayloom_password_id=$id' "$state/config.json" >"$state/saved-config.json"
    put_config "$state/saved-config.json" "/data/$dir/config.json"
    saved_args=(-e FEILIAN_LOGIN_METHOD=password-file -e "WAYLOOM_PASSWORD_ID=$suffix"
        --mount "type=volume,src=$volume,volume-subpath=$dir/secrets,dst=/run/secrets,readonly")
}

# 正式客户端以 --check 强制账号密码登录，建连后经隧道访问
# 隧道内的 HTTP 服务（IP 与隧道 DNS 解析的域名），上报断开后退出。
# 每轮使用独立的登录态目录。
run_check() {
    local dir=/data/check-$2
    saved_login "check-$2" "$1"
    docker run --rm --network "$net" \
        --cap-drop ALL --cap-add NET_ADMIN --device /dev/net/tun \
        --memory 256m --memory-swap 256m --pids-limit 64 --read-only \
        --security-opt no-new-privileges:true -v "$volume:/data" \
        "${saved_args[@]}" \
        -e "FEILIAN_PROBE_URLS=http://10.99.0.1:7000/ http://svc.test:7000/health" \
        --entrypoint /usr/local/bin/feilian-cli "$image" --check "$dir/config.json"
}
v1_logins() { docker exec "$gw" grep -c 'mock-api /api/v1/login' /tmp/mock.log || true; }
info "端到端验收（feilian-cli --check）：账号密码登录 → 建连 → 隧道 → 经隧道访问 HTTP 服务"
run_check it-password right >"$state/check.log" 2>&1 || die "验收失败：$(tail -n 20 "$state/check.log")"
grep -q '端到端验收通过' "$state/check.log" || die "验收未给出通过结论：$(tail -n 20 "$state/check.log")"
for origin in http://10.99.0.1:7000 http://svc.test:7000; do
    [[ $(grep -Fc "经隧道访问 $origin：TCP 成功，HTTP 200" "$state/check.log") == 1 ]] ||
        die "未确认经隧道访问 $origin 成功：$(grep 经隧道访问 "$state/check.log")"
done
grep -q '已向服务端上报断开' "$state/check.log" || die "验收结束时未上报断开"
[[ $(v1_logins) == 1 ]] || die "验收应只登录一次（实际 $(v1_logins) 次）"
if run_check wrong-password wrong >"$state/check-wrong.log" 2>&1; then
    die "错误密码不应通过验收"
fi
grep -q 'code=10110001' "$state/check-wrong.log" || die "错误密码未报告被拒绝：$(tail -n 5 "$state/check-wrong.log")"
if grep -q 'wrong-password\|用户名或密码错误' "$state/check-wrong.log"; then
    die "日志回显了密码或服务端提示"
fi
[[ $(v1_logins) == 2 ]] || die "错误密码应只提交一次登录（累计 $(v1_logins) 次）"


wait_ready() {
    local deadline=$((SECONDS + 90))
    while ((SECONDS < deadline)); do
        if [[ $(docker inspect -f '{{.State.Running}}' "$client" 2>/dev/null || true) == true ]] &&
            docker exec "$gw" feilian-testkit http-get "$client_ip:18080" localhost:18080 /auth-status 2>/dev/null |
            grep -qx ready; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# 保持控制面在线，延迟首次握手，以区分本地监听与代理就绪。
docker exec "$gw" wg set wg0 listen-port 51821
client_id=$(docker run -d --name "$client" --network "$net" \
    --cap-drop ALL --cap-add NET_ADMIN --device /dev/net/tun \
    --memory 256m --memory-swap 256m --pids-limit 64 --read-only \
    --security-opt no-new-privileges:true --restart unless-stopped \
    -v "$volume:/data" -e CORPLINK_AUTH_LISTEN=0.0.0.0:18080 \
    --entrypoint /usr/local/bin/feilian-cli "$image" /data/config.json)
client_ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$client")
for _ in $(seq 1 30); do
    metrics=$(docker exec "$gw" feilian-testkit http-get "$client_ip:18080" localhost:18080 /metrics 2>/dev/null) || metrics=
    if grep -qx 'handshake_age_seconds -1' <<<"$metrics"; then break; fi
    sleep 1
done
grep -qx 'handshake_age_seconds -1' <<<"$metrics" || die "未观测到等待握手的隧道"
docker exec "$gw" feilian-testkit http-get "$client_ip:18080" localhost:18080 /auth-status |
    grep -qx connecting || die "首个握手前提前报告就绪"
listeners=$(docker exec "$client" ss -H -lnt)
for port in 1080 18080; do
    grep -q "%eth0:$port " <<<"$listeners" || die "端口 $port 未限制在容器发布网卡"
done
docker exec "$gw" wg set wg0 listen-port 51820
wait_ready || die "客户端未在 90 秒内就绪：$(docker logs --tail 30 "$client" 2>&1)"
docker exec "$gw" feilian-testkit socks-check "$client_ip:1080" 10.99.0.1:7000 e ||
    die "就绪后 SOCKS5 数据面不可用"

restarts0=$(docker inspect -f '{{.RestartCount}}' "$client")
metrics=$(docker exec "$gw" feilian-testkit http-get "$client_ip:18080" localhost:18080 /metrics)
age=$(awk '$1 == "handshake_age_seconds" {print $2}' <<<"$metrics")
((age >= 0)) || die "就绪后没有有效的握手：$metrics"

reports0=$(docker exec "$gw" grep -c '/vpn/report' /tmp/mock.log || true)
start=$(date +%s)
docker events --filter "container=$client" --filter event=die \
    --format '{{.Actor.Attributes.exitCode}}' >"$die_log" 2>"$state/events.err" &
events=$!

info "切断网关出口；最后握手在 ${age}s 前，等待客户端按 240s 阈值退出"
docker exec "$gw" tc qdisc replace dev eth0 root netem loss 100%

exit_code=
for _ in $(seq 1 300); do
    exit_code=$(head -n1 "$die_log" 2>/dev/null || true)
    [[ -n $exit_code ]] && break
    sleep 1
done
elapsed=$(($(date +%s) - start))
# 先恢复出口，减少 Docker 重启后控制面请求继续失败的次数。
docker exec "$gw" tc qdisc replace dev eth0 root netem delay 10ms >/dev/null 2>&1 || true
kill "$events" >/dev/null 2>&1 || true
wait "$events" 2>/dev/null || true
events=
[[ -n $exit_code ]] || die "300 秒内客户端未退出"

low=$((240 - age - 10))
high=$((255 - age + 15))
info "首次退出：code=${exit_code}，耗时 ${elapsed}s（允许 ${low}..${high}s）"
[[ $exit_code == 110 ]] || die "握手超时退出码应为 110，实际 $exit_code"
((elapsed >= low && elapsed <= high)) || die "退出耗时 ${elapsed}s 不在 ${low}..${high}s 窗口"

wait_ready || die "Docker 重启后客户端未恢复：$(docker logs --tail 40 "$client" 2>&1)"
restarts1=$(docker inspect -f '{{.RestartCount}}' "$client")
((restarts1 > restarts0)) || die "Docker 未重启容器（RestartCount ${restarts0} -> ${restarts1}）"
docker exec "$gw" feilian-testkit socks-check "$client_ip:1080" 10.99.0.1:7000 e ||
    die "重启后 SOCKS5 数据面不可用"

metrics=$(docker exec "$gw" feilian-testkit http-get "$client_ip:18080" localhost:18080 /metrics)
age_after=$(awk '$1 == "handshake_age_seconds" {print $2}' <<<"$metrics")
((age_after >= 0 && age_after < 60)) || die "重启后握手未恢复：handshake_age_seconds=$age_after"

logs=$(docker logs "$client" 2>&1)
if [[ $(grep -c "握手间隔超过 150s 告警阈值" <<<"$logs") != 1 ]]; then
    die "150s 告警缺失或未去重（期望 1 次）"
fi
if [[ $(grep -c "握手超时（阈值 240s）" <<<"$logs") != 1 ]]; then
    die "240s 超时日志缺失（期望 1 次）"
fi
if [[ $(grep -c "握手" <<<"$logs") != 2 ]]; then
    die "存在逐轮握手日志（期望仅告警与超时两条）"
fi
for field in 网关 最后握手 间隔 rx_bytes= tx_bytes=; do
    grep -q "$field" <<<"$logs" || die "诊断日志缺少 $field"
done
if grep -qF "$client_key" <<<"$logs"; then die "日志包含私钥"; fi
if grep -qF "it.jwt.token" <<<"$logs"; then die "日志包含会话令牌"; fi
if [[ $(grep -c "SOCKS5 已就绪" <<<"$logs") -lt 2 ]]; then die "重启后未重新就绪"; fi
reports1=$(docker exec "$gw" grep -c '/vpn/report' /tmp/mock.log || true)
[[ $reports1 == "$reports0" ]] || die "握手超时退出后仍发送了断开上报"

info "进程级恢复通过：退出 ${elapsed}s，重启 ${restarts0}->${restarts1}，握手 ${age_after}s 前，数据面恢复"

# 第二个客户端场景：握手保持正常但目标服务停止；运行期会话失效后须自动重登。
docker rm -f "$client_id" >/dev/null
client_id=
docker cp "$gw:/data/config.json" "$state/config.json"
[[ $(jq -r .state "$state/config.json") == Login ]] || die "前一场景未留下有效登录态"
saved_login health it-password
logins0=$(v1_logins)
client_id=$(docker run -d --name "$client" --network "$net" \
    --cap-drop ALL --cap-add NET_ADMIN --device /dev/net/tun \
    --memory 256m --memory-swap 256m --pids-limit 64 --read-only \
    --security-opt no-new-privileges:true --restart unless-stopped \
    -v "$volume:/data" -e CORPLINK_AUTH_LISTEN=0.0.0.0:18080 \
    "${saved_args[@]}" \
    -e 'FEILIAN_PROBE_URLS=http://10.99.0.1:7001/ http://svc.test:7000/health' \
    --entrypoint /usr/local/bin/feilian-cli "$image" /data/health/config.json)
client_ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$client")
wait_ready || die "健康检查客户端未就绪"
[[ $(v1_logins) == $((logins0 + 1)) ]] || die "账号密码模式启动时未强制重新登录（已有登录态不得沿用）"
info "数据面检测：停止目标服务，保持 WireGuard 握手，等待连续三轮失败自动重启"
docker exec "$gw" sh -c 'kill "$(cat /tmp/serve.pid)"'
logins0=$(v1_logins)
restarts0=$(docker inspect -f '{{.RestartCount}}' "$client")
deadline=$((SECONDS + 320))
while ((SECONDS < deadline)); do
    restarts1=$(docker inspect -f '{{.RestartCount}}' "$client")
    ((restarts1 > restarts0)) && break
    sleep 1
done
((restarts1 > restarts0)) || die "数据面全部不可达后未自动重启：$(docker logs --tail 25 "$client" 2>&1)"
logs=$(docker logs "$client" 2>&1)
grep -q '公司地址连续 3 轮全部不可达' <<<"$logs" || die "不是数据面检测触发重启：$logs"
docker exec -d "$gw" sh -c 'feilian-testkit serve 10.99.0.1:7000 >/tmp/serve2.log 2>&1'
wait_ready || die "数据面故障后未重新就绪"
docker exec "$gw" feilian-testkit socks-check "$client_ip:1080" 10.99.0.1:7000 e || die "数据面重连后不通"
[[ $(v1_logins) == $((logins0 + 1)) ]] || die "数据面重建后应恰好重新登录一次（实际 $(($(v1_logins) - logins0)) 次）"

info "会话检测：使运行期会话失效，等待自动重登和恢复；另一个探测地址始终不可达"
logins0=$(v1_logins)
docker exec "$gw" touch /tmp/feilian-session-expired
restarts0=$(docker inspect -f '{{.RestartCount}}' "$client")
deadline=$((SECONDS + 100))
while ((SECONDS < deadline)); do
    restarts1=$(docker inspect -f '{{.RestartCount}}' "$client")
    if ((restarts1 > restarts0)) && [[ $(v1_logins) == $((logins0 + 1)) ]]; then break; fi
    sleep 1
done
((restarts1 > restarts0)) || die "运行期会话失效未重启"
wait_ready || die "会话失效后未就绪"
[[ $(v1_logins) == $((logins0 + 1)) ]] || die "会话失效后未恰好重登一次"
logs=$(docker logs "$client" 2>&1)
grep -q '运行期会话已失效' <<<"$logs" || die "未识别运行期会话失效：$logs"
docker exec "$gw" feilian-testkit socks-check "$client_ip:1080" 10.99.0.1:7000 e || die "重登后数据面不可用"
info "运行期恢复通过：数据面全部失败重启；单服务故障不误判；会话失效自动重登并恢复 SOCKS5"

info "凭据保护：正式运行模式使用错误密码，跨一个检测周期仍不得重试或重启"
docker rm -f "$client_id" >/dev/null
client_id=
docker exec "$gw" mkdir -m 700 /data/rejected
jq '.state = "Init"' "$state/config.json" >"$state/rejected.json"
chmod 600 "$state/rejected.json"
put_config "$state/rejected.json" /data/rejected/config.json
logins0=$(v1_logins)
client_id=$(docker run -d --name "$client" --network "$net" \
    --cap-drop ALL --cap-add NET_ADMIN --device /dev/net/tun \
    --memory 256m --memory-swap 256m --pids-limit 64 --read-only \
    --security-opt no-new-privileges:true --restart unless-stopped \
    -v "$volume:/data" -e CORPLINK_AUTH_LISTEN=0.0.0.0:18080 \
    -e FEILIAN_LOGIN_METHOD=password -e FEILIAN_USERNAME=it@example.com -e FEILIAN_PASSWORD=wrong-password \
    -e 'FEILIAN_PROBE_URLS=http://svc.test:7000/' \
    --entrypoint /usr/local/bin/feilian-cli "$image" /data/rejected/config.json)
client_ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$client")
failed=0
for _ in $(seq 1 30); do
    if docker exec "$gw" feilian-testkit http-get "$client_ip:18080" localhost:18080 /auth-status 2>/dev/null |
        grep -qx failed; then failed=1; break; fi
    sleep 1
done
((failed)) || die "错误密码未进入 failed"
sleep 65
[[ $(v1_logins) == $((logins0 + 1)) ]] || die "错误密码被重复提交"
[[ $(docker inspect -f '{{.RestartCount}}' "$client") == 0 ]] || die "failed 状态仍触发 Docker 重启"
info "凭据保护通过：failed 保持可诊断，错误密码仅提交一次"
