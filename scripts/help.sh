#!/bin/bash
set -euo pipefail

subcommands() {
    case "$1" in
        colima) cat <<'EOF'
start                  检查并按需启动 default 虚拟机，等待 Docker 就绪
stop                   停止本项目容器和 default 虚拟机，暂停自动恢复
EOF
            ;;
        corplink) cat <<'EOF'
start [PROBE_URLS="地址1 地址2"]   按需启动 Colima 和飞连容器，提供本机 SOCKS5 1080
stop                   停止飞连容器并记住主动停止状态
stop-all               停止飞连，无其他运行容器时一并停止 Colima
auth                   首次登录或重新授权，在浏览器完成飞书确认
check URL=https://公司地址/       通过 1080 实测公司地址
logs                   查看飞连客户端日志
build                  在构建环境编译飞连镜像，导入日常实例
rollback               切回上一版镜像，复用登录态
EOF
            ;;
        sing-box) cat <<'EOF'
start                  启动本地端口，沿用 TUN 和系统代理设置
stop                   停止宿主机分流服务
apply [FILE=路径|URL=HTTPS地址]    应用当前配置、指定原生 JSON，或导入 JSON/YAML 订阅
check                  校验当前配置
logs                   查看分流服务日志
tun-check              检查 TUN 配置及公网路由冲突
tun-on                 开启 TUN，服务停止时只保存设置
install-helper         首次批准安装专用后台服务，或升级已安装版本
uninstall-helper       TUN 关闭后卸载专用后台服务
tun-off                关闭 TUN，已启动的本地端口继续服务
proxy-on               开启 macOS 系统代理
proxy-off              关闭 macOS 系统代理
profile                查看当前配置
connections            查看活动连接
latency-test NODE=出口  测量 Clash 统一延迟，可用 URL 指定测试地址
speed-test NODE=出口   测量下载、上传和 HTTPS 请求耗时，默认测本机直连
password NODE=名称     将节点密码或 UUID 写入个人配置
trace URL=https://目标/   查询本次连接的实际出口
EOF
            ;;
        watchdog) cat <<'EOF'
enable                 注册并加载 macOS 登录守护
disable                移除守护和登录项，运行中的代理继续服务
EOF
            ;;
        build) cat <<'EOF'
app                    构建本机 arm64 App（默认 React，WAYLOOM_SHARED_DESKTOP=0 选择 SwiftUI）
desktop                构建共享桌面开发版 App
local-dmg              生成可在本机安装的 arm64 DMG
dmg                    生成 GitHub Releases 用的 arm64 DMG，附 sing-box 对应源码
EOF
            ;;
        test) cat <<'EOF'
all                    运行常规测试和隔离回归
updates                验证 App 更新版本判断和 DMG 附件选择
tun                    单独验证 launchd 启停与 TUN 回退
images                 单独验证镜像升级与回退
live URL=https://公司地址/   短暂停止本机飞连容器，实测守护恢复
EOF
            ;;
        *) echo "未知命令组：$1" >&2; return 2 ;;
    esac
}

view=${1:-overview}
if [[ $view != overview && $view != all ]]; then
    subcommands "$view" | awk -v group="$view" '{print "make " group " " $0}'
    exit
fi

group_line() {
    local group=$1 actions=$2 description=$3
    if [[ $view == all ]]; then
        actions=$(subcommands "$group" | awk '{list = list sep $1; sep = "|"} END {print list}')
    fi
    if [[ -n $actions ]]; then
        printf '%-36s %s\n' "make $group $actions" "$description"
    fi
}

group_line colima 'start|stop' '启停 Colima 虚拟机'
group_line corplink 'start|stop|auth' '管理飞连代理 1080 和登录授权'
group_line sing-box 'start|stop|apply' '管理本地代理和分流服务'
cat <<'EOF'
make status                          查看服务、守护和 TUN 状态
make doctor [URL=https://目标/]      实测代理连通性和实际出口
EOF
if [[ $view == all ]]; then
    echo 'make deps                            安装并显示依赖'
    group_line watchdog '' '管理登录守护'
    echo 'make lint                            检查脚本、Rust 格式和 Clippy'
    group_line test '' '运行指定测试'
    group_line build '' '构建 App 或分发包'
    echo 'make help [all]                      查看常用命令或完整命令列表'
    echo
    echo '单独运行命令组（如 make corplink）可查看各子命令的用法。'
else
    echo
    echo '单独运行命令组可查看子命令用法。首次安装用 make deps，完整列表用 make help all。'
fi
