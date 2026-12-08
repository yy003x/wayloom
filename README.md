# Wayloom · 织路

Wayloom 是 macOS 菜单栏代理客户端。使用自己的节点或订阅，可以让指定应用连接本地端口，也可以开启系统代理或 TUN。需要访问公司网络时，可以额外启用飞连内网。

App 内置 sing-box、Colima、Lima、Docker CLI、Compose 和飞连镜像。首次使用本地代理无需额外安装软件或授权管理员权限。

> **当前源码版本 1.1.0 支持 Apple Silicon，最低 macOS 15.0。** 现有 v1.0.0 安装包需要 macOS 27.0。下载时请核对发布版本和系统要求。[GitHub Releases](https://github.com/yy003x/wayloom/releases)

## 为什么需要它

| 常见问题 | Wayloom 的处理方式 |
| --- | --- |
| 公司内网、个人代理、国内直连互相抢流量 | 一份规则按域名、网段和规则集选择出口 |
| 飞连只能整机开启，影响个人网络 | 飞连作为独立 SOCKS5 出口 `127.0.0.1:1080`，只接管命中的公司流量 |
| 切换 TUN / 系统代理后残留路由或 DNS | 停止时记录并释放本次接管，失败可重试清理 |
| 配置分散在脚本、App 和终端里 | App、Make 和 CLI 共用 `~/.config/wayloom/profile.json` |
| 代理配置有误 | 导入前预览，应用前由内核校验，替换 TUN 失败时恢复原配置 |

## 功能

- **统一入口**：本机 `127.0.0.1:2080` 同时提供 HTTP 与 SOCKS5；应用也可以显式连接该端口。
- **TUN 全局接管**：虚拟网卡接管 TCP / UDP，域名匹配后使用 Fake-IP，DNS 查询由内核处理。
- **规则分流**：按 `domain`、`domain_suffix`、`ip_cidr`、`rule_set` 和 `network` 匹配，支持转发、拒绝和默认出口。
- **三种模式**：`rule` 按规则分流，`global` 使用全局出口，`direct` 直接连接目标。
- **飞连出口**：在 Colima 中运行飞连客户端，提供本机 SOCKS5 1080；首次在浏览器完成飞书授权。
- **智能 DNS** 让本机直连使用当前网络的 DNS。代理节点域名可跟随当前网络，也可使用指定的 UDP 或 HTTPS 上游。TUN 会接管 53 端口。
- **启动验收**检查内核和 TUN 路由。可以另外指定必须可达的网站。
- **流量入口**首次启动只开启本地端口，之后沿用已保存的 TUN 和系统代理选择。关闭这两个开关后，本地端口仍可使用。
- **菜单栏 App** 提供本地代理、飞连内网、代理配置和网络诊断，点击菜单栏图标可直接打开控制面板。
- **凭据存储**：节点密码、VLESS UUID 和订阅地址保存在个人配置文件中，文件权限为 `0600`。
- **自动更新**：App 每 24 小时检查 GitHub 正式 Release，也可手动检查。

## 架构

```mermaid
flowchart LR
  subgraph Mac["macOS"]
    Apps["应用 / 浏览器 / 终端"]
    TUN["TUN 虚拟网卡<br/>172.30.254.0/30"]
    Mixed["mixed 入口<br/>127.0.0.1:2080"]
    Kernel["sing-box 内核"]
    Rules["规则引擎"]
    Corp["飞连容器<br/>SOCKS5 127.0.0.1:1080"]
    Public["公网 SOCKS5 节点"]
    UI["菜单栏 App / Make / CLI"]
    Manager["TUN 后台<br/>io.localproxy.manager"]
  end

  Apps -->|系统流量| TUN --> Kernel
  Apps -->|显式代理| Mixed --> Kernel
  Kernel --> Rules
  Rules -->|公司域名 / 网段| Corp --> Company["公司内网"]
  Rules -->|公网规则| Public --> Internet["互联网"]
  Rules -->|国内 / 私有地址| Internet
  UI --> Manager --> TUN
  UI --> Kernel
```

控制面由 Rust 程序统一实现：App、Make 和 CLI 都调用同一个 `wayloom` 控制程序，启动、校验、状态查询、停止清理共用同一把服务锁。TUN 由专用后台 `io.localproxy.manager` 管理，首次安装需要管理员批准一次，之后同一账户可免密启停。

## 快速开始

### 环境要求

- 1.1.0 安装包的目标为 Apple Silicon 和 macOS 15.0 或更高版本。以下开发工具用于源码开发与打包。
- Xcode Command Line Tools（完整 Xcode 用于打包和签名）。
- Rust 1.89+。
- Homebrew 安装的 `sing-box` 1.13 或更高版本。依赖检查和打包会验证本机内核支持 `local.prefer_go`。
- 使用飞连时需要 Colima / Docker；App 安装包已随带 Colima、Lima、Docker CLI、Compose 和飞连镜像。

```sh
make deps                         # 检查并安装依赖
make sing-box check               # 校验当前配置
make sing-box start               # 开启本地端口，沿用已保存的流量入口
make status                       # 查看服务、飞连、守护和端口状态
```

验证本机代理：

```sh
curl --noproxy '' --proxy socks5h://127.0.0.1:2080 \
  -sS -o /dev/null -w '%{http_code}\n' https://example.com/
```

停止：

```sh
make sing-box stop                # 停止宿主机分流，释放 TUN 路由和系统代理
make corplink stop                # 单独停止飞连容器
make corplink stop-all            # 停止飞连，并在无其他容器时关闭 Colima
```

### 安装 App

从 GitHub Releases 下载与你的 macOS 版本兼容的 `wayloom-arm64.dmg`，打开后将 `Wayloom.app` 拖入「应用程序」，再从那里启动。[下载 Wayloom](https://github.com/yy003x/wayloom/releases)

安装包使用项目自己的签名证书，未经 Apple 公证。如果首次打开时 macOS 提示无法验证开发者，确认安装包来自项目的 GitHub Release 后，可前往「系统设置 → 隐私与安全性」，在 Wayloom 的提示旁点「仍要打开」。[Apple 的首次打开说明](https://support.apple.com/zh-cn/102445)

1. 打开「节点规则」，选择「导入文件」「添加订阅」或「可视化编辑」。公网节点和凭据由你的代理服务提供方提供。
2. 预览节点、组和规则，选择订阅自带分流、局域网直连或大陆直连模板，再确认应用。
3. 在「本地代理」点击启动。应用可直接使用 `127.0.0.1:2080`。需要其他应用跟随时，再选择系统代理或授权安装 TUN 后台。飞连只在需要公司内网时配置。

升级沿用已有节点、规则、端口和流量入口。旧配置若只保存凭据引用，请在「节点密码」补填密码或 UUID，点「应用个人配置」。旧订阅可在「订阅管理」补填原 HTTPS 地址。新版 App 首次启动时会检查已安装的 TUN 服务，需要升级时请求管理员授权。取消授权或更新失败后，可以在「设置 → TUN 服务」重试。

从源码构建：

```sh
make build local-dmg              # 使用本机已有飞连镜像生成测试 DMG
make build app                    # 只生成 App
```

命令会打印产物在 `/tmp` 下的完整路径。

源码目录中的 Make 优先调用「应用程序」中的 Wayloom，其次查找旧版 `local-proxy.app`。没有安装 App 时，从源码构建并使用 `~/.config/wayloom/bin/` 下的 CLI，供 launchd 在重启时调用。升级期间，`make status` 也能使用旧位置的 CLI。

首次使用 TUN：

1. 在「本地代理」启动代理，然后开启「TUN 虚拟网卡」。
2. 在系统弹窗中批准安装 TUN 服务。只使用本地端口时可以直接使用代理。
3. 之后可通过控制面板或 `make sing-box start|stop` 免管理员密码启停。

## 使用方式

### 三种代理模式

| 模式 | 行为 | 适用场景 |
| --- | --- | --- |
| `rule`（默认） | 按 `rules` 顺序匹配，未命中使用 `final` | 公司、个人、国内流量混合 |
| `global` | 全部业务流量使用全局出口，可由顶层 `selected` 指定 | 临时统一走某个代理 |
| `direct` | 业务流量直接连接目标，规则保留但不执行 | 排障或临时关闭上游 |

切换模式会保留原有规则。TUN 的 DNS 接管和飞连外层连接防回环在三种模式下继续生效。

### 三种流量入口

| 入口 | 开启方式 | 说明 |
| --- | --- | --- |
| TUN | 首次默认关闭，之后沿用已保存的选择 | 由 TUN 后台接管 TCP / UDP |
| macOS 系统代理 | 运行中在「本地代理」切换，下次启动沿用上次选择 | 让遵循系统代理设置的应用使用本地端口 |
| mixed 端口 | 随服务启停 | 默认 `127.0.0.1:2080`，供应用显式连接 |

TUN 与系统代理可以同时开启。要切换为仅系统代理，先开启系统代理，再关闭 TUN。已有其他公网 TUN 或外部系统代理时，先释放相应入口，否则启动会失败并给出提示。

TUN 运行时，已授权后台会把 Wayloom 开启的系统代理迁移到当前的 Wi-Fi 或以太网。如果手工设置仍指向本地端口，Wayloom 会保留监听，提示解除设置后再停止。

## 配置

App、Make 和 CLI 都从 `~/.config/wayloom/profile.json` 读取和保存个人配置。「节点规则」可在 Finder 中打开该文件。升级时，如果新位置没有配置，Wayloom 会将旧版实际选用的配置原样复制过来。已有的新配置优先。以后可用 `make sing-box apply FILE=/绝对路径/profile.json` 导入其他文件，后续编辑都保存在个人配置目录。

最小示例：

```json
{
  "tun": false,
  "system_proxy": false,
  "mixed_port": 2080,
  "api_port": 2081,
  "tun_checks": {
    "public_url": "https://www.apple.com/library/test/success.html"
  },
  "nodes": [],
  "rules": [],
  "final": "direct"
}
```

### 字段说明

| 字段 | 说明 |
| --- | --- |
| `mode` | `rule`、`global` 或 `direct`；省略时默认 `rule` |
| `tun` | TUN 开关，启动时沿用已保存的选择 |
| `system_proxy` | 是否设置 macOS 系统代理 |
| `mixed_port` | HTTP / SOCKS5 混合入口，默认 `2080` |
| `api_port` | Clash API 控制端口，默认 `2081`，不能与 mixed 相同 |
| `dns` | 代理上游 DNS。`{"type":"local"}` 跟随当前网络，`{"type":"https","server":"223.5.5.5"}` 指定 DoH，也支持 `udp`。省略时使用 UDP `1.1.1.1`。 |
| `dns_server` | 旧写法，等价于 UDP 上游 |
| `real_ip_domains` | 可选的 TUN Fake-IP 例外，默认空列表。例如 `["printer.example.com", "+.lab.example.com"]`，前者只匹配自身，后者匹配根域和所有子域。导入和刷新订阅时保留本机设置。 |
| `tun_checks` | 手动诊断目标和必测项目 `required`，默认只验证内核和路由 |
| `nodes` | SOCKS5、HTTP(S)、Shadowsocks、Trojan 或 VLESS 上游节点 |
| `local_rules` | 优先匹配的个人规则，刷新订阅时保留 |
| `groups` | 命名出口组，可在组内切换节点 |
| `rules` | 分流规则，按顺序匹配 |
| `selected` | 全局模式或 `selected` 规则的出口 |
| `final` | 未命中规则时的默认出口 |

### 节点

```json
{
  "nodes": [
    {"tag": "corplink", "server": "127.0.0.1", "port": 1080},
    {"tag": "public-proxy", "label": "公网代理", "server": "proxy.example.com", "port": 1080,
     "username": "user"}
  ]
}
```

- `tag` 必须唯一，只能包含字母、数字、`-` 和 `_`。
- `label` 用于界面显示。
- 认证节点在 `password` 字段填写密码或 VLESS UUID，也可以用 `make sing-box password NODE=节点名` 写入个人配置。
- `tag` 为 `corplink`、地址为本机 1080 的节点会被识别为飞连出口，TUN 会优先放行 Colima 和飞连控制域名。

### 出口组

```json
{
  "groups": [
    {
      "tag": "office",
      "outbounds": ["public-proxy", "direct"],
      "selected": "public-proxy"
    }
  ]
}
```

组成员可引用直连、节点和其他组。手动选择组使用 `selected` 指定出口，自动测速组由内核按照 URL 响应时间选择。组间引用会检查循环。

### 分流规则

```json
{
  "rules": [
    {"label": "公司服务", "domain": ["git.example.com"], "outbound": "corplink"},
    {"label": "公司网段", "ip_cidr": ["192.0.2.0/24"], "outbound": "corplink"},
    {"label": "公网代理", "rule_set": ["geosite-openai", "geosite-github"], "outbound": "selected"},
    {"label": "国内直连", "rule_set": ["geosite-cn", "geoip-cn"], "outbound": "direct"},
    {"label": "阻止 UDP", "network": "udp", "domain": ["example.com"], "action": "reject"}
  ],
  "final": "direct"
}
```

- 匹配条件：`domain`、`domain_suffix`、`ip_cidr`、`rule_set`，可叠加 `network`（`tcp` / `udp`）。
- 转发使用 `outbound`，可填节点、`selected` 或 `direct`。
- 拒绝使用 `"action": "reject"`。
- 大陆直连模板附带 V2Fly 域名和 ipverse 的 CN 注册网段，首次启动可离线使用，数据随应用更新。其他 `geosite-*` / `geoip-*` 引用按需从 SagerNet 下载并缓存。[数据来源与许可](config/sing-box/rules/NOTICE.txt)
- 完整示例见 [`config/sing-box/profile.routing.example.json`](config/sing-box/profile.routing.example.json)。

### DNS 与探测

TUN 后台按实际出口选择地址族。「本地代理」显示「仅 IPv4」或「IPv4 + IPv6」。启动、换网和唤醒时，后台会检查出口网卡的 IPv6 源地址和公网路由。只有两者都可用才启用 IPv6 TUN 和 IPv6 Fake-IP，IPv4 TUN 与本地端口在两种网络下均可使用。

通过命令行单独更新后台后，若 TUN 正在运行，执行一次 `make sing-box tun-on` 即可应用新版本。

进入 TUN 的 TCP / UDP 53 查询由 `sing-box` 接管。规则模式对匹配域名分流规则的地址查询使用 Fake-IP，全局模式对所有域名使用 Fake-IP。在配置编辑器的「DNS → 返回真实 IP 的域名」中添加例外后，这些域名按原有出口选择解析器，返回实际地址。仅 IPv4 时，原本使用 Fake-IP 的域名和对应例外的 AAAA 查询均返回空结果。

例外域名使用可在直连和代理间切换的出口组时，返回的地址 TTL 为 1 秒。多个例外域名共用同一 IP 时，SSH 等不携带域名的连接可能按最近解析的域名分流。若这些域名需要走不同出口，请将它们移出例外名单，使用 Fake-IP 区分。

「本机直连」使用 macOS 当前物理网络的 DNS。在「节点规则 → 可视化编辑 → 基础 → DNS → 代理上游」选择「跟随当前网络」后，代理节点域名也使用这个解析器，有线与 Wi-Fi 切换时会跟随新出口。需要固定服务器时，选择「自定义 UDP」或「自定义 HTTPS」并填写 IP。

TUN 查询 HTTPS、SVCB 等真实记录时，使用域名规则所指定出口的 DNS。规则只适用于 TCP 或 UDP、或域名未匹配时，使用默认出口的 DNS。通过 Clash API 在直连和代理节点之间切换后，后续查询会跟随出口组当前的选择。

在规则模式中，如果默认出口最终选中 SOCKS5，mixed 收到的域名会保留给出口解析，包括仅在公司内网可解析的名称。此时 CIDR 和 GeoIP 规则匹配已有目标 IP；需要按名称分流的连接可以使用域名规则。

开启或替换 TUN 时，后台检查内核、控制端口和公网路由是否指向本次创建的接口。网站默认用于手动诊断。可视化编辑器中勾选的项目写入 `tun_checks.required`，在当前模式适用时，需要在 15 秒内经本次 TUN 返回 HTTP 2xx 或 3xx。

开机时先加载上次验收通过的配置。有线与 Wi-Fi 互切时，Wayloom 监听 macOS 的网络变更通知，等新出口取得地址和默认路由后，核对 TUN 路由与 sing-box 实际选用的网卡。网卡和路由就绪会继续使用当前内核，并通过新连接复查已勾选的必测网站。单个网站失败只记录诊断。原有 TCP 长连接可能需要应用重连。

地址族发生变化、TUN 路由缺失或内核持续使用旧网卡时，后台才重新加载 TUN。候选配置验收失败会恢复上次配置；同一网络和配置下可通过 `make sing-box tun-on` 手动重试。

公司 Git 服务使用 SSH 时，可以为其固定内网 IP 单独配置 `ip_cidr` 规则。

## macOS App

点击菜单栏图标或从「应用程序」打开 Wayloom，会直接显示控制面板，默认打开「本地代理」。窗口已打开时会回到前台，关闭后可以再次点击图标打开。要退出界面，可在侧栏底部的「设置 → 关于」点击「退出界面」。

| 侧栏位置 | 页面 | 内容 |
| --- | --- | --- |
| 代理服务 | 本地代理 | 代理启停、本地 HTTP / SOCKS5 地址与一键复制、TUN / 系统代理开关、节点与规则统计、服务健康、更新检查 |
| 代理服务 | 飞连内网 | Colima / 容器 / 授权三步状态、启动与停止、飞书授权入口 |
| 代理配置 | 代理模式 | 规则分流、全局代理、直连和对应出口选择，支持应用与撤销 |
| 代理配置 | 节点规则 | 查看、搜索或编辑节点、出口组和分流规则，支持可视化和完整 JSON 编辑 |
| 代理配置 | 节点密码 | 在个人配置中填写密码或 VLESS UUID |
| 网络诊断 | 活动连接 | 实时连接表，支持搜索和自动刷新 |
| 网络诊断 | 出口测速 | 单独或批量测试各出口的统一延迟、下载和上传速率，最多 4 项并发 |
| 网络诊断 | 运行日志 | 最近 32 KB 内核输出，支持自动刷新、复制 |
| 底部 | 设置 | TUN 后台安装 / 卸载、更新、配置与运行数据位置、版本信息 |

「停止代理」和 `make sing-box stop` 会等待本项目的 TUN 路由和系统代理释放。若显示「停止未完成」，可点击「重试清理」或再次运行停止命令。

「节点规则」支持本地文件和 HTTPS 订阅，可以读取 Wayloom JSON 或 Clash/Mihomo YAML。支持显式节点、`select` 和 `url-test` 组、域名与关键词、CIDR、GeoSite/GeoIP、常用网络组合条件和 MATCH。预览会列出不兼容的节点、组和规则。暂不支持 provider 引用、脚本、fallback / load-balance 策略组。

导入保留本机端口、DNS、探测和流量入口。刷新订阅还会保留个人规则、本地额外添加的节点、组和仍可用的出口选择。订阅管理支持手动刷新，以及应用运行期间每日更新。服务停止时只保存配置。

订阅中的规则随来源更新。早期版本混存了订阅和个人规则，首次更新这类配置时，预览会让你勾选要保留的个人规则。只有更新时间变化时，现有代理连接会继续使用同一内核。从另一台 Mac 导入配置时，可以在预览中按服务器、端口和用户名补录密码或 UUID。

「本地代理 → 服务健康 → 出口 IP」显示当前生效的代理组和节点。点击「所选节点」旁的「查询」，Wayloom 会通过该节点访问 Cloudflare 并显示公网 IP。规则模式下，探测网站平时的分流规则不影响这次查询。有多个独立出口组时可选择要查看的组。面板打开期间，已查询的节点发生切换时会重新测量。「本机直连」可单独查询当前物理网络的公网 IP。

「本地代理 → 服务健康 → 测延迟」对四个配置网址采用同一测法。先发送一次 HTTP HEAD 预热，再显示复用同一连接的第二次 HEAD 耗时。只能取得新建连接的样本时，结果标注「含建连」。每行显示目标网址、实际出口和该网址返回的 HTTP 状态。跳转会显示原网址的 3xx，4xx、5xx 也会保留测到的毫秒数。公司、国外和国内网站按当前规则经 TUN 或本地代理访问，并用内核连接表核实出口。规则模式另外核对公司网址是否走飞连。「本机直连」使用配置中的公网探测网址，固定绑定当前物理网卡。

「网络诊断 → 出口测速」默认显示「节点延迟」。点击「全部测延迟」可以并发测试本机直连和公网代理节点，也可以单独重测某个出口。飞连使用服务健康里的公司网址验收。延迟测试的默认目标是 Clash Verge 的 `http://cp.cloudflare.com/generate_204`。每个出口先发送一次 HEAD 预热，再记录同一连接上第二次 HEAD 的响应时间。目标提前关闭连接时，结果标为「含首次建连」。

切换到「上下行网速」可以单测或并发测量吞吐量。默认使用 Apple 网络质量测试服务，也可指定兼容 Network Quality 的 HTTPS 配置地址。「HTTPS 请求耗时」包含新建连接和读取响应。上下行负载最长 10 秒，并发测试会共享本机带宽。两种测试都通过选中的出口单独拨号，代理停止时也可使用。

## 飞连内网

飞连客户端运行在 Colima 的 Linux 容器中，通过 macOS 用户登录会话提供本机 SOCKS5：

| 服务 | 地址 |
| --- | --- |
| 飞连 SOCKS5 | `127.0.0.1:1080` |
| 授权与状态服务 | `127.0.0.1:18080` |
| macOS 系统代理 / DNS | 由使用者通过 Wayloom 管理 |

首次使用：

```sh
make deps
make colima start
make corplink build               # 构建本地飞连镜像
make corplink start PROBE_URLS="https://git.example.com"
make corplink auth                # 输入企业识别码，在浏览器完成飞书授权
make watchdog enable              # 安装登录守护，容器异常时自动恢复
make corplink check URL="https://git.example.com"
```

App 侧栏「飞连内网」提供相同的启动、停止和授权入口。没有配置企业识别码时，首次启动会要求输入。

### 生命周期与恢复

- `make corplink stop` 只停止飞连容器，并记住主动停止状态。
- `make corplink stop-all` 停止飞连，并在没有其他运行容器时关闭 Colima default 虚拟机。
- 登录守护每分钟检查一次；容器缺失或退出时恢复已启用的服务，状态端口长期无响应时重启容器。
- `make colima stop` 会暂停自动恢复；再次 `make corplink start` 重新启用。
- `make corplink rollback` 切回上一版镜像，并继续挂载原登录态目录。
- 飞书登录失效需要本人确认；待授权状态显示为 `pending`。

升级 App 后，下次启动飞连会比较随包镜像 ID。新镜像就绪或进入等待授权状态后才记为部署成功，启动失败会尝试恢复旧镜像和登录态。显式执行 `make corplink build` 或 `make corplink rollback` 会保留该本地镜像选择。更换容器前会为上一版镜像保留 `previous` 标签。

### 数据位置

| 内容 | 路径 |
| --- | --- |
| sing-box 个人配置、节点密码及规则 | `~/.config/wayloom/profile.json` |
| App 的订阅更新偏好 | `~/.config/wayloom/preferences.json` |
| 飞连配置、设备身份及登录凭据 | `~/.config/wayloom/corplink/` |
| 已验收的 mixed 启动配置及所用内置规则、生效快照、控制令牌 | `~/.config/wayloom/service/` |
| 飞连启停意图、暂停状态、镜像选择及探测地址 | `~/.config/wayloom/corplink-state/` |
| 分流缓存、数据库、用户服务日志 | `~/.cache/wayloom/sing-box/` |
| 飞连运行探测计数 | `~/.cache/wayloom/corplink/` |
| App 的 TUN 更新及订阅重试记录 | `~/.cache/wayloom/panel-state.json` |

私有部署可把企业根证书以 PEM 格式放入 `~/.config/wayloom/corplink/control-ca.pem`。升级时会从旧目录读取飞连选择，包括 `XDG_STATE_HOME` 指向其他卷的情况。正在运行的容器仍可使用原挂载。系统 TUN 后台的运行数据由 root 管理，位于 `/private/var/db/io.localproxy.manager/`。

## 命令手册

`make` 或 `make help` 按组列出常用命令，`make help all` 显示完整列表。单独运行命令组（如 `make corplink`）可查看该组子命令。

### sing-box

| 命令 | 说明 |
| --- | --- |
| `make sing-box start` | 启动本地端口，沿用 TUN 和系统代理设置 |
| `make sing-box stop` | 停止宿主机分流，释放 TUN 路由和系统代理 |
| `make sing-box apply [FILE=路径\|URL=HTTPS地址]` | 应用原生配置或导入节点规则 |
| `make sing-box check` | 校验当前配置 |
| `make sing-box tun-check` | 检查 TUN 配置及公网路由冲突，不更改网络 |
| `make sing-box tun-on` / `tun-off` | 开启 / 关闭 TUN；服务停止时只保存设置 |
| `make sing-box proxy-on` / `proxy-off` | 独立控制 macOS 系统代理 |
| `make sing-box profile` | 查看节点和规则，隐藏密码 |
| `make sing-box connections` | 查看活动连接 |
| `make sing-box latency-test NODE=direct` | 通过指定出口测量统一延迟，可用 `URL=HTTP(S)地址` 指定目标 |
| `make sing-box speed-test NODE=direct` | 指定节点标签测速并输出 JSON，可用 `URL=HTTPS配置地址` 指定测速服务 |
| `make sing-box logs` | 查看服务日志 |
| `make sing-box password NODE=名称` | 将节点密码或 VLESS UUID 写入个人配置 |
| `make sing-box trace URL=https://目标/` | 查询本次连接的实际出口 |
| `make sing-box install-helper` | 安装或升级 TUN 后台 |
| `make sing-box uninstall-helper` | 关闭 TUN 后卸载后台 |

### 飞连与诊断

| 命令 | 说明 |
| --- | --- |
| `make corplink start [PROBE_URLS="地址1 地址2"]` | 按需启动 Colima 和飞连容器 |
| `make corplink stop` / `stop-all` | 停止容器 / 连同 Colima 一起停止 |
| `make corplink auth` | 首次登录或重新授权 |
| `make corplink check URL=…` | 通过 1080 实测公司地址 |
| `make corplink logs` | 查看飞连客户端日志 |
| `make corplink build` / `rollback` | 构建镜像 / 切回上一版 |
| `make colima start` / `stop` | 启停 Colima default 虚拟机 |
| `make watchdog enable` / `disable` | 注册 / 移除登录守护 |
| `make status` | 一次查看服务、守护、Colima、容器、授权和隧道指标 |
| `make doctor [URL=…]` | 实测代理连通性和实际出口 |
| `make lint` | 检查脚本、Rust 格式和 Clippy |
| `make test [all\|updates\|tun\|images\|live]` | 运行测试 |

## 诊断与恢复

### 状态含义

| 状态 | 含义 | 处理 |
| --- | --- | --- |
| `running` | 服务已就绪 | 正常使用 |
| `local_only` | 本地 HTTP / SOCKS5 正常监听，系统代理和 TUN 均关闭 | 应用可以直接连接本地端口 |
| `stopped` | 服务未运行 | 启动代理 |
| `unhealthy` | 进程存在但控制接口未就绪 | 查看日志，停止后重试 |
| `cleanup_required` | 本次停止仍有路由 / 系统代理未释放 | 点击「重试清理」或再次停止 |

停止服务或从 TUN 切到 mixed 时，会先保存本次接管的范围（`stop-network.json`），以便中断后继续清理。退出 TUN 时由已安装的特权后台刷新 macOS DNS 缓存。系统代理仍指向本项目、但无法识别所属网络服务时，受管进程会停止，面板会显示待检查的代理端口。

### 常用排查

```sh
make status
make doctor
make sing-box trace URL=https://example.com/
make sing-box logs
make corplink logs
```

- **启动提示已有其他 TUN**：先关闭其他代理工具的 TUN，或运行 `make sing-box tun-check` 查看冲突。
- **系统代理冲突**：已有外部系统代理时，先关闭后再启用本项目系统代理。
- **TUN 后台缺失或版本不匹配**：在「设置」或 `make sing-box install-helper` 安装 / 更新。
- **飞连一直 `pending`**：打开 `http://127.0.0.1:18080/` 完成飞书授权；失效时执行 `make corplink auth`。
- **Colima 未运行**：`make colima start`，或用 `make corplink start` 自动拉起。
- **修改配置后断网**：停止代理，恢复上一份 `profile.json`，再启动并查看 `tun_checks` 探测结果。

## 安全与隐私

- 配置目录权限为 `0700`；运行配置包含认证信息，仅当前账户可读。
- 控制令牌保存在本机，Clash API 只绑定回环地址，并通过受管进程身份核对控制连接。
- 节点密码和 VLESS UUID 以明文保存在当前个人配置的 `nodes[].password`。导入时只对相同端点沿用本地凭据。生效记录保存校验值，便于识别已保存、尚未应用的密码变更。
- 订阅地址经标准输入传递，保存在个人配置的 `subscription.url`。分享时使用 `wayloom profile` 导出，输出省略节点密码、凭据引用和订阅地址。在另一台 Mac 导入时可补录密码。下载和重定向都要求 HTTPS，文件大小上限为 4 MiB。
- 飞连容器使用 TUN 和 `NET_ADMIN`，SOCKS5 与授权端口只接受容器发布端口所在网卡进入的连接。
- App 更新只读取 GitHub 正式 Release；下载由浏览器完成。

## 开发

```sh
make deps
bash scripts/dev-env.sh cargo test --workspace --locked
make lint
make test
```

Rust 编译产物与依赖缓存、Swift 模块缓存和测试临时文件默认位于 `/tmp/wayloom-<用户 ID>-<工作区标识>/`。直接调用语言工具时使用 `bash scripts/dev-env.sh <命令>` 加载相同环境。开发和测试入口默认加载 `.env.example`，可用本机 `.env` 覆盖目录前缀或指定 sing-box 对应源码目录。

习惯直接运行 `cargo test` 的开发者，在新工作区执行一次：

```sh
bash scripts/dev-env.sh --configure-cargo
```

该命令把当前工作区的临时编译路径写入本机 `.cargo/config.toml`，Git 会忽略这个文件。

### 目录结构

```text
apps/
  cli/                 Rust 控制程序（App 与 Make 共用）
  macos/app/           SwiftUI 菜单栏 App
backend/               sing-box 配置渲染、平台与 launchd 管理
providers/corplink/    飞连客户端、隧道与控制面源码
config/sing-box/       配置示例
scripts/               依赖、打包、飞连和诊断脚本
tests/                 生命周期、恢复、镜像和更新测试
packaging/macos/       Info.plist、签名与许可证材料
launchd/               TUN 后台与飞连守护任务
```

### 构建与发布

```sh
make build app                    # 本机 App
make build local-dmg              # 本机测试 DMG
make build dmg                    # 生成 dist/wayloom-arm64.dmg
```

`app` 和 `local-dmg` 使用 ad-hoc 签名。本机打包、安装和 Wayloom 凭据管理都无需登录钥匙串。

公开发行时，发布者将 `rcodesign` 加入 `PATH`，用 `WAYLOOM_SIGNING_P12` 指定包含项目签名证书和私钥的 PKCS#12 文件，用 `WAYLOOM_SIGNING_PASSWORD_FILE` 指定仅发布者可读的单行口令文件。两个文件放在仓库外。打包脚本核对项目固定的证书指纹，直接从文件签署可执行文件、App 和 DMG，并关闭联网时间戳。签名工具已验证版本为 `apple-codesign 0.29.0`。[rcodesign 签名文档](https://gregoryszorc.com/docs/apple-codesign/stable/apple_codesign_rcodesign_signing.html)

```sh
WAYLOOM_SIGNING_P12=/private/path/wayloom.p12 \
WAYLOOM_SIGNING_PASSWORD_FILE=/private/path/wayloom.pass make build dmg
```

分发包从仓库内 Dockerfile 构建飞连生产镜像，自动获取与内核匹配的 sing-box 源码、配方和补丁，校验后放入 DMG。也可用 `SING_BOX_SOURCE_DIR` 指定已有的源码材料。打包脚本核对可执行文件的架构、最低系统版本和签名，并校验磁盘映像。

发布到 GitHub Releases 时，使用与根 `Cargo.toml` 版本匹配的 `v主.次.补丁` 标签，上传 `wayloom-arm64.dmg`。App 的更新检查按这个文件名查找下载附件。

### 测试

| 命令 | 覆盖内容 |
| --- | --- |
| `make test updates` | App 更新版本判断和 DMG 附件选择 |
| `make test tun` | launchd 启停与 TUN 回退 |
| `make test images` | 镜像升级与回退 |
| `make test live URL=…` | 短暂停止本机飞连容器，验证守护恢复与数据面恢复 |
| `make test all` | 常规测试和隔离回归 |

## 许可证与第三方组件

- `sing-box` 以 GPL-3.0 分发。GitHub 分发用的 DMG 附带对应源码 `sing-box-source.tar.gz`，App 内附 GPL 全文、版权声明和 SBOM。
- 飞连容器所用的源码、构建文件、许可证和依赖补丁位于同版本的 [providers/corplink/](providers/corplink/)。
- 本仓库未单独声明开源许可证；分发和再使用前请核对各第三方组件的许可证与商标要求。
