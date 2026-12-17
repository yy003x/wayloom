# Wayloom · 织路

Wayloom 是 macOS 和 Windows 上的桌面网络分流工具。它用 sing-box 把流量送往直连、个人代理或飞连内网。你可以只让一个应用使用本地代理，也可以通过系统代理或 TUN 接管整机流量，再从面板查看每条连接实际使用的出口。

**macOS 15.0 及以上（Apple Silicon）**。打开 DMG，将 Wayloom 拖入「应用程序」。[下载 v1.0.0 DMG](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/1.0.0/wayloom-arm64.dmg)

**Windows 11 x64**。完整解压 ZIP，打开 `Wayloom.exe`。[下载 v1.0.0 ZIP](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/1.0.0/wayloom-windows-x64.zip) · [Windows 使用说明](packaging/windows/README.md)

两个发布页提供相同的安装包和 SHA-256 校验值。[GitLab 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0) · [GitHub 发布页](https://github.com/yy003x/wayloom/releases/tag/v1.0.0)

## 安装和第一次连接

1. 下载 DMG，将 `Wayloom.app` 拖入「应用程序」，从那里打开。正式包使用项目离线自签证书，未经 Apple 公证。首次打开遇到开发者验证提示时，请先核对发布页的 SHA-256，再按 macOS 的提示为 Wayloom 单独批准打开。[Apple 首次打开说明](https://support.apple.com/zh-cn/102445)
2. 点击菜单栏图标，打开「节点规则」。从服务商导入节点文件、添加 HTTPS 订阅，或用可视化编辑器填写服务器、端口和认证信息。应用自带的空配置使用直连，公网代理账号由使用者提供。
3. 在导入预览中确认代理模式、生效规则数和默认出口，补齐需要的密码后应用。首次选择「使用导入规则」时沿用配置声明的代理模式，刷新订阅时保留本机模式。选择基础或大陆直连模板会切换到规则分流，也可以在应用前改选其他模式。
4. 在「本地代理」启动服务。默认在 `127.0.0.1:2080` 同时提供 HTTP 和 SOCKS5。需要 macOS 应用跟随时开启「系统代理」，需要接管普通 TCP/UDP 应用时开启「TUN 虚拟网卡」。首次安装 TUN 后台需要本机管理员批准。
5. 打开「出口测速 → 出口 IP」，选择要检查的节点，点击「查询节点出口 IP」。要检查某个具体网站命中了哪条出口，访问该网站后在「活动连接」搜索域名。

只使用安装包时，无需准备 Rust、Homebrew 或源码。下面的命令可独立验证本地 SOCKS5 监听及一次 HTTPS 请求。

```sh
curl --noproxy '' --proxy socks5h://127.0.0.1:2080 \
  --silent --show-error --output /dev/null --write-out '%{http_code}\n' \
  https://www.apple.com/robots.txt
```

## 流量从哪里进入，按什么规则分流

| 入口 | 适用场景 | 开启后的行为 |
| --- | --- | --- |
| 本地端口 | 只代理终端、浏览器配置或指定应用 | 将该应用的 HTTP 或 SOCKS5 代理设为 `127.0.0.1:2080` |
| macOS 系统代理 | 让遵守系统代理设置的应用共用同一入口 | Wayloom 为活动网络服务设置回环代理，关闭时释放自己接管的设置 |
| TUN 虚拟网卡 | 处理普通 TCP/UDP 连接和经过 TUN 的 DNS 请求 | macOS 公网路由进入受管的 `utun` 接口，sing-box 按规则选出口，再使用活动物理网卡发出 |

三种入口共用配置。「代理模式」决定进入 Wayloom 的流量如何转发。

| 模式 | 出口 |
| --- | --- |
| 规则分流 | 先匹配个人规则 `local_rules`，再依序匹配基础规则 `rules`，最后使用 `final` |
| 全局代理 | 使用当前选中的节点或出口组 |
| 直连 | 使用本机网络直接连接 |

有线、Wi-Fi 切换或系统唤醒时，后台会核对活动网络服务、网卡和网关、内核报告的默认网卡以及 TUN 路由。物理出口准备好后，能继续使用的内核会保留。需要替换时会先验收候选配置，失败则恢复上次生效的配置。可在有线和 Wi-Fi 上分别使用「本机直连」查询各自的公网 IP。

## 节点、规则和订阅

个人配置位于 `~/.wayloom/config/profile.json`。「节点规则」提供可视化编辑、完整 JSON 编辑和校验。「节点密码」将密码或 VLESS UUID 写入相应节点，运行中修改后点击「应用个人配置」使其生效。

| 内容 | 支持范围 |
| --- | --- |
| 节点 | SOCKS5、HTTP、Shadowsocks、Trojan、VLESS。TLS、WebSocket、gRPC、REALITY 等选项取决于节点协议 |
| 出口组 | 手动选择组和按 URL 响应时间选择的自动组。成员可以是 `direct`、节点或另一个出口组 |
| 规则 | 精确域名、域名后缀、关键词、IP 网段和规则集，可附加 TCP/UDP 匹配条件，动作支持转发或拒绝 |
| 导入 | Wayloom JSON、Clash/Mihomo YAML、本地文件或 HTTPS 订阅。预览列出无法处理的字段、策略或规则，补齐凭据后可再次预览 |
| 模板 | 使用导入规则、局域网直连其余走代理、局域网和中国大陆直连其余走代理。只含节点的文件会采用基础模板 |
| 订阅 | 手动刷新或在 Wayloom 运行期间按日更新。刷新保留个人规则、本地单独添加的节点与组，以及仍然有效的选择 |

下面是一份可校验的配置示例。把 `proxy.example.net` 换成自己的 SOCKS5 服务地址。`docs.example.net` 经 `work` 转发，其他目标直连。`work` 可在 `office` 和 `direct` 之间切换。

```json
{
  "tun": false,
  "system_proxy": false,
  "mixed_port": 2080,
  "api_port": 2081,
  "dns": { "type": "local" },
  "nodes": [
    { "tag": "office", "server": "proxy.example.net", "port": 1080 }
  ],
  "groups": [
    { "tag": "work", "outbounds": ["office", "direct"], "selected": "office" }
  ],
  "rules": [
    { "domain": ["docs.example.net"], "outbound": "work" }
  ],
  "final": "direct"
}
```

`tag` 用于规则引用，`label` 是面板显示名称。`selected` 也可作为规则出口，表示使用当前选择。大陆直连模板使用随包分发的域名和 IPv4/IPv6 地址段，其他 `geosite-*` 或 `geoip-*` 规则集按需下载。[初始配置](config/sing-box/profile.default.json) · [含公司内网和公网节点的分流示例](config/sing-box/profile.example.json) · [早期 Windows 包的分流示例](config/sing-box/profile.routing.example.json) · [规则数据来源及许可](config/sing-box/rules/NOTICE.txt)

## DNS 和 Fake-IP

「节点规则 → 可视化编辑 → 基础 → DNS」控制代理上游。直连解析使用 macOS 当前物理网络的解析器，代理上游可以跟随网络，也可以固定。

基础和大陆直连模板默认按已知内网 IP、`localhost`、`.local` 和 `.home.arpa` 分流。需要通过 HTTP 或 SOCKS5 访问其他内网主机时，可在「基础 → DNS → 局域网探测主机」填写完整主机名（配置字段 `lan_probe_domains`）。名单默认为空。连接到达局域网规则时，Wayloom 仅对名单中的主机查询当前网络 DNS，先查 IPv4，未命中再查 IPv6，每次最多 250 毫秒。一个地址族的答案全部位于局域网网段时才直连。探测未命中则把原域名交给后续规则或默认出口。

| `dns` 配置 | 行为 |
| --- | --- |
| `{"type":"local"}` | 跟随活动网络的 DNS，适合经常切换 Wi-Fi、有线网络或需要网络内名称解析的场景 |
| `{"type":"udp","server":"223.5.5.5"}` | 对代理上游使用指定 IP 的 UDP DNS |
| `{"type":"https","server":"1.1.1.1"}` | 使用指定 IP 的 HTTPS DNS 服务 |
| 省略 `dns` | 代理上游默认使用 UDP `1.1.1.1` |

TUN 接管经过它的 TCP/UDP 53 查询。规则模式为匹配域名分流规则的地址查询分配 Fake-IP，全局模式为域名地址查询分配 Fake-IP。直连模式使用真实解析。Wayloom 用映射把后续连接还原到域名并分流。IPv4 地址池是 `198.19.0.0/16`，支持 IPv6 的网络还可使用 `fc00:198:19::/96`。只有受管 TUN 的 DNS 请求会进入这套流程。

在 `real_ip_domains` 中填写 `printer.example.net` 可为该域名返回真实地址，`+.lab.example.net` 同时匹配根域和子域。多个例外域名若解析到同一个 IP，缺少域名信息的后续连接可能无法区分它们。需要按域名送往不同出口时，保留 Fake-IP 映射。

## 查看出口、延迟和网速

| 想知道什么 | 操作 | 结果如何解读 |
| --- | --- | --- |
| 当前节点对外使用哪个 IP | 「本地代理 → 服务健康 → 出口 IP → 所选节点」 | 根据生效规则寻找被引用的出口和内核当前选择，显式通过该节点访问 Cloudflare。多个独立选择组可分别查询 |
| 本机网络直接出网使用哪个 IP | 同一区域的「本机直连」 | 将查询绑定到当前物理网卡。节点或网络切换后可重新查询 |
| 公司、国外、国内网站及本机直连的响应延迟 | 「本地代理 → 服务健康 → 测延迟」 | 对各自配置的网址发送 HTTP HEAD 预热，再测第二次 HEAD。结果显示毫秒、HTTP 状态及能核实的出口。需要新建连接的样本会标注「含建连」 |
| 比较一个出口组的成员 | 「代理模式 → 出口选择」，点击组名旁的「测延迟」 | 默认向 `https://www.apple.com/robots.txt` 发送 HEAD 请求。嵌套组保留直属成员的选中标记，另列各节点的延迟或错误。右键可设置本组的 HTTP(S) 网址，留空恢复默认。更换订阅时，同名组也从默认网址开始 |
| 哪个代理节点响应较快 | 「出口测速 → 节点延迟」 | 对各出口使用同一目标，可逐个或并发测量。默认使用 `http://cp.cloudflare.com/generate_204` |
| 出口能传多少数据 | 「出口测速 → 上下行网速」 | 使用 Apple 网络质量测试服务或指定的 HTTPS 测速配置，分别显示下载、上传和 HTTPS 请求耗时。并发项目会共享本机带宽 |
| 某个域名实际走了哪个节点 | 「活动连接」搜索域名，或运行 `make sing-box trace URL=https://example.com/` | 查看此次连接的出口链。规则模式可以让不同网站使用不同节点 |

所选出口本身就是 `direct` 时，面板只显示一次查询结果。节点切换后，上一节点的查询结果会清除，点击「查询」可取得新节点的出口 IP。

在可视化编辑器中配置公司、国外、国内和公网探测网址。示例使用 `robots.txt`。公司地址需填写可从企业内网访问的站点。`tun_checks.required` 可以包含 `company`、`overseas`、`domestic`、`public`。默认必测名单为空。勾选的目标会参与 TUN 启动和替换验收，公司、国内、国外三类用于规则模式。换网复查会绑定受管的虚拟网卡并核实路由。

## 飞连内网

在 macOS 的「飞连内网」中填写企业识别码并选择登录方式。已有连接可通过「修改登录设置」切换企业，保存后会断开并重新连接。首次使用新企业时需完成该企业的授权，面板会分别显示虚拟机、容器和授权状态。Wayloom 随包提供 Colima、Lima、Docker CLI、Compose 和 Linux ARM64 飞连镜像。首次创建虚拟机需要联网。

Windows 托盘的「飞连内网」也支持以下两种登录方式，使用随包 QEMU 虚拟机运行 Linux x64 客户端。[Windows 飞连设置](packaging/windows/README.md#飞连内网)

- **飞书授权**是默认方式。首次启动按浏览器提示确认。
- **账号密码**适用于启用飞连 v1 密码登录、且账号无需额外验证的企业。填写飞连用户名、手机号或邮箱及密码后，容器会在启动时自动登录，会话失效时重新登录。遇到凭据被拒绝或需要额外验证时，会暂停自动登录，可修改凭据或切回飞书授权。

macOS 上的密码保存在本机 Colima 虚拟机内的 root 专用文件中，容器以只读方式挂载。管理该虚拟机或 Docker 的用户可以读取密码。停止飞连后保留凭据，切换企业、改用飞书授权或更新密码时删除旧凭据。

飞连按企业识别码保存内网健康探测地址和控制面 CA。切换企业时，原企业的设置移出活动配置，切回时自动恢复。

企业启用自签网关证书时，客户端从飞连官方 HTTPS 企业发现接口取得该企业的网关叶证书。连接动态节点 IP 时，客户端核对完整证书、有效期、服务器用途和 TLS 握手签名。网关证书只用于节点探测、建连和断开上报，企业门户和飞书登录仍按各自域名校验证书。已使用该模式的安装会在下次启动时重新查询证书。手工指定门户且仅使用本地 CA 的部署可以在飞连配置中设置 `"directory_gateway_tls": false`。

- 飞连的本机 SOCKS5 地址是 `127.0.0.1:1080`，授权与状态页位于 `http://127.0.0.1:18080/`。
- 在个人配置中添加 `{"tag":"corplink","server":"127.0.0.1","port":1080}`，把公司域名或网段的 `outbound` 设为 `corplink`。需要访问的公网域名可以继续使用其他节点。
- 源码入口的飞连启停、状态查询和登录守护使用同一套脚本和专用实例，已安装 App 可提供工具和镜像。用 `make watchdog enable` 注册守护后，它按保存的启停意图恢复服务。`make corplink stop` 停止飞连容器；升级时也能识别并停止旧 default 中使用原数据目录的飞连。`make corplink stop-all` 在专用实例没有其他运行容器时一并关闭该实例。

## 配置、凭据与运行数据

用户数据根目录在 macOS 为 `~/.wayloom`，在 Windows 为 `%USERPROFILE%\.wayloom`。下表中的路径均相对于该目录，子目录按需创建。

| 目录 | 读取 | 写入 |
| --- | --- | --- |
| `config/` | 个人节点、密码或 UUID、出口组、订阅和面板偏好 | 保存 `profile.json`、`preferences.json` |
| `config/service/` | 启动配置、内置规则、服务恢复记录 | 运行配置、控制锁、已应用的状态；Windows 系统代理恢复记录 |
| `cache/`、`cache/sing-box/` | 面板重试时间、规则缓存、数据库与日志 | `panel-state.json`、规则缓存、内核数据库与日志 |
| `corplink/data/` | 企业配置、CA、设备身份和会话 | 保存企业配置和登录数据；Windows 按企业哈希分目录，来宾会话保存在对应数据盘 |
| `corplink/state/` | 企业选择、启停意图、探测设置、待清理记录 | 更新状态和企业设置；Windows 在 `companies/<hash>/login.dpapi` 保存当前用户加密的凭据 |
| `corplink/cache/` | 守护探测计数或 Windows 企业虚拟机日志 | 刷新计数或写入 `<hash>/vm.log` |
| `cache/webview/` | Windows 共享桌面的 WebView2 配置和浏览器缓存 | WebView2 用户数据 |
| `docker/` | macOS 的锁、镜像选择和飞连目录标识 | 协调服务操作、记录所用镜像和挂载目录 |
| `docker/colima/`、`docker/client/`、`docker/cache/` | macOS 飞连专用实例、Docker context 和 Colima 镜像缓存 | VM 系统盘和数据盘、客户端配置、下载缓存 |
| `docker/qemu/<hash>/` | Windows 企业数据盘 | QEMU 持久化 `portable.ext4` |
| `tmp/` | 当前操作的输入、临时配置或引导数据 | 测速、导入和诊断用的临时文件，操作结束后清理 |
| `backups/` | 回退时读取备份 | 保存迁移前的独立副本 |
| `bin/` | 源码模式调用独立 CLI | 本机源码构建更新可执行文件；发行包从安装位置读取随包工具 |
| `build/<checkout>/`、`dist/` | 对应工作区的依赖、缓存和构建物 | 编译中间文件、测试工作区和分发包 |
| `release/` | 发布工具读取 GitLab 令牌、Sparkle 私钥和显式指定的签名材料 | 由发布者配置 |

升级前先停止旧版飞连代理并退出面板。首次启动按条目导入旧配置、企业数据和启停状态；同名目标的原有内容存入 `backups/storage/`，中断后从未完成的条目继续。macOS 在专用 Colima 实例中启动飞连。使用密码登录且新实例缺少凭据时，可从已运行的旧 default 实例导入当前企业的一份凭据；旧实例已停止时，可在飞连设置中重新填写密码。原虚拟机、镜像和其他项目的容器仍保存在旧实例中。Windows 使用当前用户的 DPAPI。

macOS 的 launchd 注册、`/private/var/db/io.localproxy.manager/`、`/private/var/db/io.localproxy.singbox-tun/`、系统代理设置和系统框架的缓存按平台要求保存。家目录超过 Unix 套接字路径长度限制时，测速会在系统临时目录创建短链接，套接字仍在 `tmp/`。Windows 的系统代理注册表和内核设备由平台管理。

Wayloom 直接从个人 JSON 读取节点密码、UUID 和订阅地址。供内核运行的配置也包含连接所需的凭据。配置目录权限为 `0700`，个人配置和已验收的服务配置为 `0600`。需要分享节点与规则时，运行 `make sing-box profile > wayloom-share.json`，导出会省略节点密码及订阅信息。接收者可在导入预览中按具体端点补录凭据。

## 常用操作与排查

| 操作 | 源码目录中的命令 |
| --- | --- |
| 查看代理、飞连和守护状态 | `make status` |
| 检查连通性及实际出口 | `make doctor`、`make doctor URL=https://example.net/robots.txt` |
| 校验、启动、停止代理 | `make sing-box check`、`make sing-box start`、`make sing-box stop` |
| 应用配置或订阅 | `make sing-box apply`、`make sing-box apply FILE=/路径/profile.json`、`make sing-box apply URL=https://example.net/nodes.yaml` |
| 启停 TUN 或系统代理 | `make sing-box tun-on` / `tun-off`、`make sing-box proxy-on` / `proxy-off`。服务停止时保存下次启动设置 |
| 检查 TUN 路由冲突、安装或卸载后台 | `make sing-box tun-check`、`make sing-box install-helper`、`make sing-box uninstall-helper` |
| 填写认证信息、读取连接和日志 | `make sing-box password NODE=office`、`make sing-box connections`、`make sing-box logs` |
| 单独测量一个出口 | `make sing-box latency-test NODE=direct`、`make sing-box speed-test NODE=office` |
| 飞连授权与验证 | `make corplink auth`、`make corplink check URL=https://公司站点/`、`make corplink logs` |
| 飞连镜像和守护 | `make corplink build` / `rollback`、`make watchdog enable` / `disable` |
| 查看全部命令与依赖 | `make help all`、`make deps` |

- **本地端口可用，其他应用仍直连。** 在「本地代理」确认 TUN 或系统代理开关。只配置本地端口时，需要使用方显式指向该端口。
- **换网后没有恢复。** 等待 Wi-Fi 或有线连接取得地址及默认路由，再执行 `make sing-box tun-on` 手动重试。到「运行日志」查看网卡、路由和必测网址结果。
- **显示「停止未完成」。** 在「本地代理」点击「重试清理」或再次执行停止命令。后台会核实自己接管的路由和系统代理。
- **飞连在等待授权。** 从「飞连内网」打开授权页。登录成功后用公司网址验证 SOCKS5 和分流。
- **macOS 应用更新。** Wayloom 默认每天从 GitLab 检查更新。Sparkle 验证清单与安装包签名，待当前编辑或操作结束后安装并重启。在「设置 → 关于 Wayloom」中可手动检查更新或关闭自动检查。需要升级 TUN 后台时，在面板中点击「更新 TUN 服务…」按系统提示授权。[发布说明](RELEASES.md)

## 从源码构建

macOS、Windows 的本地打包和 Windows CI 默认使用共享 React 界面。共享桌面需要 Go 1.26 或更高版本，以及 Node.js 24 和 npm。

| 构建入口 | 共享 React 界面（默认） | 显式选择原生界面 |
| --- | --- | --- |
| macOS | `make build app` | `WAYLOOM_SHARED_DESKTOP=0 make build app`（SwiftUI） |
| Windows PowerShell | `./scripts/package/windows.ps1 -OutputDirectory <新目录>` | 在同一命令加 `-SharedDesktop:$false`（WinForms） |
| Windows CI | 发布分支推送或手动触发 | 手动触发时取消勾选 `shared_desktop` |

macOS 的 `local-dmg`、`dmg` 沿用相同选择规则。`make build desktop` 单独构建共享桌面开发包。Windows 从 `Wayloom.exe` 打开面板，完整 ZIP 由工作流装入 QEMU 和 guest。[Windows 11 验收](docs/plans/shared-desktop.md)

在 Apple Silicon Mac 上准备 Xcode、Homebrew 和 Rust 1.89 或更高版本。App 和 Make 共用 Rust 控制程序。Make 优先使用已安装的 Wayloom，也可在没有安装 App 时从源码构建 CLI。

飞连在 `default` 实例运行。源码编译飞连镜像、打包和常规容器测试默认使用独立的 `wayloom-build` 实例。第一次需要 Docker 时，脚本会以 2 个 CPU、4 GiB 内存、20 GiB 磁盘创建它，以后按需启动并复用镜像。已安装的 App 使用飞连时只需日常实例。

```sh
make deps
make lint
make test all
make build app
```

`make build app` 和 `make build local-dmg` 在构建实例中准备飞连镜像，输出本机 ad-hoc 签名产物并打印路径。`make corplink build` 则会把构建好的镜像导入日常实例，供飞连下次启动使用。默认构建只准备专用的 `wayloom-build`。完成后可在仓库中运行 `(source scripts/corplink/environment.sh && use_colima_environment && colima stop --profile wayloom-build)` 释放内存，镜像和构建缓存会保留。显式设置 `CORPLINK_BUILD_CONTEXT` 时，构建和恢复测试使用调用者的 `DOCKER_CONFIG`（默认 `~/.docker`）中注册的 context。

Rust、Swift、共享桌面和测试的构建缓存位于 `~/.wayloom/build/<checkout>/`。`make test tun` 使用隔离的 launchd 服务。`make test live URL=…` 会短暂停止本机飞连容器，检查真实守护恢复。

共享桌面的正式包由 `make build dmg` 生成到 `~/.wayloom/dist/wayloom-arm64.dmg`。发布者需在 `PATH` 中提供 `rcodesign`，并通过 `WAYLOOM_SIGNING_P12` 和 `WAYLOOM_SIGNING_PASSWORD_FILE` 指定仓库外的 PKCS#12 证书及口令文件。脚本校验证书指纹、各可执行文件的架构和最低系统版本、App 和 DMG 签名以及磁盘映像。可用 `SING_BOX_SOURCE_DIR` 指定与固定内核对应的源码材料。

每个 macOS 更新都要递增 `packaging/macos/info.plist` 的 `CFBundleVersion`。打包时使用与 App 内置公钥配对的 Ed25519 私钥签署更新包和 `~/.wayloom/dist/appcast.xml`。私钥默认位于 `~/.wayloom/release/sparkle/ed25519.key`，可通过 `WAYLOOM_UPDATE_KEY_FILE` 指定。需要在 macOS 图形会话中验证自动升级时，执行 `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer bash scripts/dev-env.sh python3 tests/update_install.py`。

发布 macOS 版本时，把 `wayloom-arm64.dmg` 和 `appcast.xml` 上传到项目 Generic Package Registry 的 `wayloom/<版本>/`，将这两个文件链接到同版本 GitLab Release。将该版本设为最新后，在签名机运行 `python3 scripts/package/sync-update-feed.py`。它从最新 Release 读取附件并将签名清单同步到客户端订阅的固定地址。发布令牌从 `~/.wayloom/release/gitlab-token` 或 `WAYLOOM_GITLAB_TOKEN_FILE` 指定的文件读取。软件包库已开启匿名拉取，后续上传到该库的文件也可匿名下载。[客户端更新清单](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/stable/appcast.xml)

双平台发布时，将 DMG、配套的 `appcast.xml` 和同一提交通过 Windows 工作流验收的 ZIP 上传到同一个版本标签。在两个最终安装包所在目录运行 `shasum -a 256 wayloom-arm64.dmg wayloom-windows-x64.zip` 和 `wc -c wayloom-arm64.dmg wayloom-windows-x64.zip`，用各文件的实际结果和该标签的下载链接更新 [RELEASES.md](RELEASES.md)，再将该版本设为 Latest。

共享桌面的 React 页面、Go/Wails 宿主和静态资源分别位于 `apps/desktop/frontend/`、`apps/desktop/backend/` 和 `apps/desktop/assets/`。宿主通过 `apps/cli/` 调用 Rust 核心 `core/`，配置、规则和导入由两端共用，系统控制器在 `core/src/platform/` 下按平台实现。原生面板在 `apps/macos/ui/` 和 `apps/windows/ui/`，macOS 更新与探测在 `apps/macos/updates/`、`apps/macos/health/`，Windows 会话、系统代理和虚拟机控制在 `apps/windows/platform/`。`providers/corplink/` 包含飞连运行时。在 Finder 里右击 Wayloom.app，选择「显示包内容」，即可在 Contents/Resources 中找到 sing-box 对应源码、Homebrew 配方、补丁、GPL 文本和 SBOM。[第三方组件声明](providers/corplink/NOTICE.md) · [sing-box 许可证](packaging/macos/GPL-3.0.txt)
