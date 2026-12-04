#!/bin/sh
# 集成测试网关（在网关容器内执行）：内核 WireGuard、测试服务、TCP 外层桥接与基础延迟。
# 环境变量：GW_KEY（网关私钥）、CLIENT_PUB（客户端公钥）。
set -eu
umask 077
printf '%s\n' "$GW_KEY" >/tmp/gw.key
ip link add wg0 type wireguard
wg set wg0 listen-port 51820 private-key /tmp/gw.key peer "$CLIENT_PUB" allowed-ips 100.64.0.2/32
ip address add 10.99.0.1/24 dev wg0
ip link set wg0 mtu 1420 up
# 与 wg-quick 一致：按 AllowedIPs 添加回程路由。
ip route add 100.64.0.2/32 dev wg0
# 测试服务只监听隧道地址：不经隧道无法访问。
nohup feilian-testkit serve 10.99.0.1:7000 >/tmp/serve.log 2>&1 &
echo $! >/tmp/serve.pid
nohup feilian-testkit bridge 0.0.0.0:7245 127.0.0.1:51820 >/tmp/bridge.log 2>&1 &
# 隧道内 DNS：客户端从隧道地址查询，响应经 wg0 返回。
nohup feilian-testkit dns 10.99.0.1:53 svc.test 10.99.0.1 2001:db8::1 >/tmp/dns.log 2>&1 &
# Central NAT 网关：testkit 创建 nat0 并加入 NatIP 路由，完成地址与选项改写。
nohup feilian-testkit central nat0 169.254.42.1 100.64.0.2 10.99.0.1 >/tmp/central.log 2>&1 &
for _ in $(seq 1 50); do
    ip link show nat0 >/dev/null 2>&1 && break
    sleep 0.1
done
if ! ip link show nat0 >/dev/null 2>&1; then
    echo "错误: Central 中继未启动" >&2
    cat /tmp/central.log >&2 || true
    exit 1
fi
# 网关方向 10 ms 延迟，接近真实链路；有损场景由客户端在测试中追加。
tc qdisc add dev eth0 root netem delay 10ms
sleep 0.5
