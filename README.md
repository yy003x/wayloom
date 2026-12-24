# Wayloom · 织路

Wayloom 是 macOS 和 Windows 上的桌面网络分流工具。它用 sing-box 把流量送往直连、个人代理或飞连内网。你可以只让一个应用使用本地代理，也可以通过系统代理或 TUN 接管整机流量，再从面板查看每条连接实际使用的出口。

**macOS 15.0 及以上（Apple Silicon）**。内部分发包为 `wayloom-arm64.zip`。解压后将 `Wayloom.app` 拖入「应用程序」，首次打开时执行安装说明中的命令。[macOS 安装说明](RELEASES.md#macos-首次打开)

**Windows 11 x64**。完整解压 `wayloom-windows-x64.zip`，打开 `Wayloom.exe`。[Windows 使用说明](packaging/windows/README.md)

GitLab 发布页列出每个版本提供的安装包和 SHA-256 校验值。[v1.0.3 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.3)

## 安装和第一次连接

1. 安装对应平台的桌面包。macOS 用户按「首次打开」说明校验并启动 Wayloom，Windows 用户完整解压后打开 `Wayloom.exe`。[macOS 首次打开](RELEASES.md#macos-首次打开)
2. 打开「订阅节点」，导入订阅或手动添加节点。在「当前配置 → 个人出口组」选择手动组的成员，或查看自动测速组。
3. 在「代理策略」选择模式和策略出口，点击「应用策略」后一起生效。代理已停止时，下次启动生效。「订阅节点」的手动组成员和「分流规则 → 系统服务」的单项出口选择后立即保存，服务出口在规则分流时使用。
4. 在「本地代理」启动服务。默认在 `127.0.0.1:2080` 同时提供 HTTP 和 SOCKS5。需要 macOS 应用跟随时开启「系统代理」，需要接管普通 TCP/UDP 应用时开启「TUN 虚拟网卡」。首次安装 TUN 后台需要本机管理员批准。
5. 在「分流规则」输入域名并选择 TCP 或 UDP，查看按配置应命中的规则和出口。点击「查看该地址的活动连接」，访问目标网站后即可对照内核报告的规则与出口链。

首次安装 TUN 或启动飞连时，窗口会显示当前阶段和已用时间。macOS 导入随包飞连镜像时还会显示已传送的百分比。点击「强制停止」可中断当前操作并清理对应服务。

右键点击状态栏或系统托盘图标，选择「退出 Wayloom（强制停止所有任务）」可直接退出，包括正在安装或有未保存草稿时。未保存的编辑会丢失。macOS 在独立进程中释放 Wayloom 接管的网络和飞连环境，清理错误记录在 `~/.wayloom/run/quit.log`。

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
| 规则分流 | 依次匹配个人规则、公司内网规则、普通导入规则、已启用的系统规则。第一条匹配决定出口，未命中使用 `final` |
| 全局代理 | 使用当前选中的节点或出口组 |
| 直连 | 使用本机网络直接连接 |

有线、Wi-Fi 切换或系统唤醒时，后台会核对活动网络服务、网卡和网关、内核报告的默认网卡以及 TUN 路由。物理出口准备好后，能继续使用的内核会保留。需要替换时会先验收候选配置，失败则恢复上次生效的配置。可在有线和 Wi-Fi 上分别使用「本机直连」查询各自的公网 IP。

## 节点、规则和订阅

个人配置位于 `~/.wayloom/config/profile.json`。在「订阅节点 → 编辑配置」可以用可视化表单或 JSON 编辑同一份草稿。「验证并保存」会校验配置，失败时保留草稿和原配置。单个节点的密码或 VLESS UUID 可在「订阅节点 → 当前配置 → 节点详情」补录。

| 配置字段 | 内容和更新方式 |
| --- | --- |
| `rules` | 个人规则与普通导入规则共用这个数组，可用 `"source": "personal"` 或 `"source": "import"` 指定来源。Wayloom 保存的个人配置含 `system_rules`，其中省略来源的规则归个人。若同时省略 `system_rules` 和 `internal_rules`，未标记的规则归普通导入。刷新订阅保留个人规则。 |
| `system_rules` | 基础分流和国内直连等模板生成的规则。 |
| `service_groups` | 各服务组选定的出口，随个人配置保存。 |
| `service_rules_file` | 引用同目录的 `system-rules.json`，其中的 JSON 数组保存系统服务分类。 |

本地引用和 GitLab 导入统一使用 `system-rules.json`。首次安装时该文件为空数组。导出的可分享配置内嵌服务分类。接收方使用本机规则库，需要先导入匹配的签名包。

飞连清单保存在同目录的 `corplink-rules.json`。首次打开「飞连内网」时，Wayloom 会将个人文件中可等价转换的内网规则写入清单。遇到无法转换的条件或动作时，会保留原文并提示核对。清单可手动编辑或从 GitLab 导入。

企业探测地址与内网规则一起维护。例如，一份清单可以写成：

```json
{
  "domain_suffix": ["corp.example"],
  "ip_cidr": [],
  "tun_checks": { "company_url": "https://git.corp.example/robots.txt" }
}
```

「保存并应用」会同时替换规则和企业探测地址。导入的清单省略 `tun_checks` 时会清空地址。规则模式下，若将 `company` 列为必测项，启动 TUN 需要提供地址。缺少地址时仍可关闭 TUN 或使用纯 mixed 代理。升级时，旧 `profile.json` 中的企业探测地址会迁入清单，清单已有地址时优先保留。

切换飞连企业时，域名和网段继续共用。Wayloom 将原企业的探测地址保存在本机 `corplink/state/company-probes.json`，切回时恢复。首次使用的新企业没有探测地址。如果将 `company` 列为必测项，请先填入新企业地址再启动 TUN。切换前未保存的草稿会保留，需重新读取当前企业的清单后再保存。保存或回滚时如果检测到外部编辑，Wayloom 会保留外部修改并提示合并。

切换企业时，macOS 会同步更新运行中 TUN 的企业探测地址，保留原有的必测或选测设置。新企业未配置地址时会清除旧目标。若旧版后台服务无法更新目标，请在「设置」更新 TUN 后台服务或先关闭 TUN。清单损坏或归属冲突时，企业探测暂停，修复后会在下次读取时继续切换。网站健康检查仍会检测其他站点。

规则模式按 **个人规则 → 飞连内网 → 普通导入规则 → 模板规则 → 系统服务分类 → 兜底** 匹配，同层按列表顺序。三份文件可以包含重叠域名。比如飞连接管公司域名，个人规则只给其中一台主机指定 TCP 直连，该主机的 UDP 仍按飞连规则拒绝。删除个人例外后，TCP 恢复走飞连。

「代理策略」在规则分流下设置「默认出口」，在全局代理下设置「全局代理出口」。点击「应用策略」后生效，代理已停止时在下次启动使用。已有配置引用 `selected` 时仍可调整「规则共用出口」。「订阅节点」管理节点、个人出口组和订阅来源。「分流规则 → 规则总览」按匹配顺序展示各层规则和兜底出口，展开可看原始序号和匹配条件。查询地址可查看首条命中、需要运行时确认的候选以及后续匹配。

| 服务组 | 转发范围 |
| --- | --- |
| A社分流 | Claude、Claude Code、Anthropic API 和专用登录、下载域名 |
| AI模型 | Grok、xAI、Gemini 和 Antigravity。登录与人机验证精确匹配 `accounts.google.com`、`oauth2.googleapis.com`、`accounts.spacexsi.com`、`auth.grokusercontent.com`、`auth.grokipedia.com`、`challenges.cloudflare.com`。可访问 `api.ipify.org` 查看本组公网 IPv4 |
| 大陆网站 | 已识别的中国大陆域名和已分配的大陆 IPv4 / IPv6 地址，首次导入时固定直连 |
| 海外网站 | 已收录的海外域名和已分配的海外 IPv4 / IPv6 地址，首次导入时使用规则默认出口 |
| 其他流量 | 以上规则未覆盖的公网地址，首次导入时使用规则默认出口 |

全新安装可以先导入这五组分类，再到「订阅节点」添加自己的节点，在「分流规则 → 系统服务」为「AI模型」选择出口。分类文件只保存匹配条件和服务组，同样适用于 TCP 和 UDP。个人屏蔽规则在个人配置中维护，公司的飞连地址在「飞连内网」中维护。

五个服务组的出口列表依次显示「默认」「节点-直连」、其他非飞连节点（`节点-名称`）和个人组（`分组-名称`，含嵌套组的所有成员均须为个人出口）。首次从 GitLab 导入时，大陆网站选「节点-直连」，其余四组选「默认」。选择「默认」后，收起的列表显示实际配置的出口，例如 `默认-MiyaIP`。在「代理策略」把默认出口改为直连并应用后，这些服务组会显示 `默认-直连`，单独选择的节点或分组继续使用原出口。服务组的选择立即保存，重新导入分类会保留已有选择。「其他流量」用于前面规则均未命中的流量。

系统规则和飞连内网由 [yangyang/wayloom-rules](https://gitlab.xiaoluxue.cn/yangyang/wayloom-rules) 独立发布。更新分类、服务组、域名库或 IP 库时，只需发布新版规则。Wayloom 1.0.3 仍使用原项目的稳定下载地址。

在「分流规则 → 系统服务」选择以下任意一种方式导入完整规则包。

- 点击「从 GitLab 导入服务规则」。如果 GitLab 要求登录，在「GitLab 下载凭据」输入有项目读取权限的 `read_api` 令牌，点击「验证并使用」。两个导入入口共用该令牌，仅本次运行有效。
- 点击「打开发布页」，登录 [GitLab](https://gitlab.xiaoluxue.cn/yangyang/wayloom-rules/-/releases) 并下载 `wayloom-rules.json`，点击「导入本地文件」选择该文件。若只替换服务分类，可在已有匹配规则库的设备上导入 `system-rules.json`。

完整包的签名和文件摘要校验通过后，Wayloom 会同时切换服务分类和规则库，并应用到正在运行的代理。下载或验签失败时继续使用原规则。已有分类时，可用「回退上一版」恢复导入前的分类及对应规则库。首次从旧版升级时，旧规则能否运行取决于本机是否仍有校验通过的旧版缓存。

「检查更新」只查询最新版本。启动时检查、自动应用均需手动开启，启动时可用环境变量 `WAYLOOM_RULES_TOKEN` 提供令牌。自动应用只更新已启用的系统服务，遇到本地手动修改的分类会提示手动导入。飞连清单始终单独预览并保存。

手动编辑时，点击文件路径打开分类，修改后点击「保存并应用」。打开草稿期间若有人改了同一份分类，保存时会提示重新读取并合并。系统服务依次匹配产品及其指定依赖、地区域名、地区 IP，最后使用「其他流量」。地区 IP 按注册地识别。OpenAI、ChatGPT、Codex、Cursor 和 Apple、GitHub、Google、YouTube 首页按地区规则匹配。[系统服务规则源文件](https://gitlab.xiaoluxue.cn/yangyang/wayloom-rules/-/blob/main/system-rules.json)

`service_groups` 支持中文组名和原英文标识，例如 `{"AI模型":"hk-01","大陆网站":"direct","海外网站":"个人组"}`。规则文件中的 `Anthropic`、`Models`、`Other` 分别对应「A社分流」「AI模型」「其他流量」。导入五组清单会保留已有的出口选择。个人或订阅规则显式引用已移除的组时，会保留原先使用的出口。每组都可以通过实际出口测 HTTP 延迟和查询公网 IP。

希望用五个服务组管理分流时，导入节点订阅请选择「按已配置的服务出口分流」。之后刷新订阅会更新节点，继续使用本机规则。选择「沿用原规则」导入带路由的订阅时，作者提供的规则会排在系统服务分类之前。

首次安装并以「沿用原规则」导入纯节点订阅时，规则模式使用局域网直连，其余流量走选中的个人出口。桌面和 macOS CLI 只在已导入服务分类且启用服务分组时默认使用服务分流模板。CLI 的 `sing-box import-file` 和 `sing-box import-url` 可用 `--original` 沿用作者规则。

| 内容 | 支持范围 |
| --- | --- |
| 节点 | SOCKS5、HTTP、Shadowsocks、Trojan、VLESS。TLS、WebSocket、gRPC、REALITY 等选项取决于节点协议 |
| 出口组 | 手动选择组和按 URL 响应时间选择的自动组。成员可以是 `direct`、节点或另一个出口组 |
| 规则 | 精确域名、域名后缀、关键词、IP 网段和规则集，可附加 TCP/UDP 匹配条件，动作支持转发或拒绝 |
| 导入 | Wayloom JSON、Clash/Mihomo YAML、本地文件或 HTTPS 订阅。预览列出无法处理的字段、策略或规则，补齐凭据后可再次预览 |
| 模板 | 服务分流（使用已导入的系统规则）、沿用原规则、局域网直连、局域网和中国大陆直连 |
| 订阅 | 手动刷新或在 Wayloom 运行期间按日更新。刷新保留个人规则、本地单独添加的节点与组，以及仍然有效的选择。订阅返回空节点列表时暂停自动应用，手动预览后可确认移除该订阅的节点 |

Windows 共享桌面支持在代理运行中刷新已有订阅，导入新配置仍需先停止代理。应用配置时，如果内核配置、系统代理设置和 TUN 必测目标都未变化，且当前服务正常，Wayloom 会保留现有连接。主动点击「重启」仍会重建会话。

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
  "system_rules": [],
  "final": "direct"
}
```

`tag` 用于规则引用，`label` 是面板显示名称。`selected` 也可作为规则出口，表示使用当前选择。系统服务和大陆直连模板使用签名规则包内的二进制规则集（`.srs`），首次使用前请导入完整包，个人添加的远程规则集按需下载。[初始配置](config/sing-box/profile.default.json) · [含公司内网和公网节点的分流示例](config/sing-box/profile.example.json) · [规则数据来源及许可](https://gitlab.xiaoluxue.cn/yangyang/wayloom-rules/-/blob/main/rules/NOTICE.txt)

## DNS 和 Fake-IP

在「设置 → 代理上游 DNS」中选择默认、跟随当前网络、自定义 UDP 或自定义 HTTPS，然后点击「应用 DNS」。固定上游支持 IPv4 和 IPv6 地址。也可在「订阅节点 → 编辑配置 → 可视化编辑 → DNS 上游」中随个人配置一起保存。直连优先使用当前网络的解析器。

macOS TUN 在规则模式下会处理直连域名的临时解析故障。这项重试仅适用于 TUN 还原的 Fake-IP 连接，且出口固定为直连，域名命中已导入的签名地区库中的具体域名或多级后缀。仅凭 `.cn` 等顶级后缀命中的域名，以及通过 mixed 端口提交的域名，沿用原有解析方式。

系统查询 IPv4 地址超时、失败或返回空结果时，Wayloom 会向当前物理网卡的 DNS 复查。只有网卡 DNS 全部超时或返回 `SERVFAIL`，才向配置的上游重试本次查询，默认上游为 `223.5.5.5`。下一次仍优先使用当前网络。

网卡 DNS 明确返回域名不存在、拒绝查询或没有 IPv4 记录时，Wayloom 保留该结果。飞连内网规则、企业探测地址、局域网探测名单和系统指定了专用 DNS 的域名不参与公网重试。选择「跟随当前网络」可关闭这项重试。

飞连的启动 DNS 独立于代理上游设置。macOS 飞连容器显式使用 `223.5.5.5`，已有容器在下次启动飞连时由 Compose 更新。Wayloom 创建或重新启动飞连专用 Colima 实例时也指定此地址。Windows 飞连来宾在启动时配置相同的 DNS。

基础和大陆直连模板默认按已知内网 IP、`localhost`、`.local` 和 `.home.arpa` 分流。需要通过 HTTP 或 SOCKS5 访问其他内网主机时，可在 JSON 编辑器的 `lan_probe_domains` 中填写完整主机名。名单默认为空。连接到达局域网规则时，Wayloom 仅对名单中的主机查询当前网络 DNS，先查 IPv4，未命中再查 IPv6，每次最多 250 毫秒。一个地址族的答案全部位于局域网网段时才直连。探测未命中则把原域名交给后续规则或默认出口。

| `dns` 配置 | 行为 |
| --- | --- |
| `{"type":"local"}` | 跟随活动网络的 DNS，适合经常切换 Wi-Fi、有线网络或需要网络内名称解析的场景 |
| `{"type":"udp","server":"223.5.5.5"}` | 对代理上游使用指定 IP 的 UDP DNS |
| `{"type":"https","server":"1.1.1.1"}` | 使用指定 IP 的 HTTPS DNS 服务 |
| 省略 `dns` | 代理上游默认使用 UDP `223.5.5.5` |

在 macOS 上，TUN 运行期间会向系统注册临时公网 DNS `172.30.254.2`。终端、浏览器和 App 使用系统默认解析时可共用 TUN。切换 Wi-Fi 和有线网络后，Wayloom 会检查默认出口和 DNS；各网卡的 DHCP、手工 DNS 和按域名指定的公司解析器继续保留。TUN 服务退出时，macOS 自动移除这项临时设置。

TUN 接管经过它的 TCP/UDP 53 查询。规则模式为匹配域名分流规则的地址查询分配 Fake-IP，全局模式为域名地址查询分配 Fake-IP。直连模式使用真实解析。Wayloom 用映射把后续连接还原到域名并分流。IPv4 地址池是 `198.19.0.0/16`，支持 IPv6 的网络还可使用 `fc00:198:19::/96`。只有受管 TUN 的 DNS 请求会进入这套流程。

在 `real_ip_domains` 中填写 `printer.example.net` 可为该域名返回真实地址，`+.lab.example.net` 同时匹配根域和子域。多个例外域名若解析到同一个 IP，缺少域名信息的后续连接可能无法区分它们。需要按域名送往不同出口时，保留 Fake-IP 映射。

## 查看出口、延迟和网速

| 想知道什么 | 操作 | 结果如何解读 |
| --- | --- | --- |
| 当前节点的出口 IP | 在「网络诊断 → 网络检查」读取运行中的出口，再查询节点出口 IP | 显示内核选中的节点及其对外 IP |
| 本机网络的出口 IP | 在「网络诊断 → 网络检查」读取网卡，再查询物理网卡出口 IP | 查询绑定到所选网卡 |
| 公司、国内和公网服务是否可达 | 在「网络诊断 → 网络检查」点击「检查网站健康」 | 查看各探测网址的结果 |
| 节点或组成员的延迟与带宽 | 在「网络诊断 → 出口测速」选择出口和项目 | 查看每个节点的延迟、带宽或失败原因 |
| 某个域名应该走哪个出口 | 在「分流规则」输入域名并选择协议 | 同时匹配时，靠前的规则优先。按服务组筛选保留原始序号，依赖运行时信息的候选会单独标明 |
| 某条连接实际走了哪个节点 | 在「活动连接」搜索域名 | 查看内核报告的规则和出口链，点击目标地址可查同一域名和协议的配置 |

所选出口本身就是 `direct` 时，面板只显示一次查询结果。节点切换后，上一节点的查询结果会清除，点击「查询」可取得新节点的出口 IP。

「检查网站健康」使用 `https://www.apple.com/robots.txt` 检测本机公网直连。要更换目标，在个人配置 `profile.json` 中设置 `tun_checks.public_url`。只配置国外或国内探测地址时，可以省略 `public_url`。企业探测地址随飞连内网清单保存在 `corplink-rules.json`。

`tun_checks.required` 可以包含 `company`、`overseas`、`domestic`、`public`。默认必测名单为空。勾选的目标会参与 TUN 启动和替换验收，公司、国内、国外三类用于规则模式。换网复查会绑定受管的虚拟网卡并核实路由。

## 飞连内网

在 macOS 的「飞连内网」中填写企业识别码并选择登录方式。已有连接可通过「修改登录设置」切换企业，保存后会断开并重新连接。首次使用新企业时需完成该企业的授权，面板会分别显示虚拟机、容器和授权状态。Wayloom 随包提供 Colima、Lima、Docker CLI、Compose 和 Linux ARM64 飞连镜像。首次创建虚拟机需要联网。

Windows 托盘的「飞连内网」也支持以下两种登录方式，使用随包 QEMU 虚拟机运行 Linux x64 客户端。[Windows 飞连设置](packaging/windows/README.md#飞连内网)

- **飞书授权**是默认方式。首次启动按浏览器提示确认。
- **账号密码**适用于启用飞连 v1 密码登录、且账号无需额外验证的企业。填写飞连用户名、手机号或邮箱及密码后，容器会在启动时自动登录，会话失效时重新登录。遇到凭据被拒绝或需要额外验证时，会暂停自动登录，可修改凭据或切回飞书授权。

macOS 将企业账号密码保存在当前用户的登录钥匙串，并绑定飞连虚拟机的 SSH 主机公钥。镜像就绪后，钥匙串工具核对企业和虚拟机身份，直接把凭据投递到该虚拟机的内存文件系统，供容器只读挂载。重建虚拟机导致主机公钥改变时，需要重新配置登录。运行期间，管理该虚拟机或 Docker 的用户仍可读取凭据。

停止飞连或启动失败后，Wayloom 清理不再使用的临时凭据，保留钥匙串记录供下次启动。切换企业、改用飞书授权或更新密码时清理旧记录。若临时文件清理失败，桌面的「停止飞连」和 `make corplink stop-all` 仍会关闭空闲虚拟机。其他容器运行时会保留虚拟机并报告清理错误。

已有的密码登录在下次通过 Wayloom 启动时迁移。钥匙串写入和回读成功、临时凭据就绪后才删除虚拟机里的旧文件。若钥匙串被锁定，请解锁后重试。迁移后退回只支持旧文件的客户端时，需要重新输入密码。飞书授权不涉及这次迁移。

配置了飞连出口或企业站点后，代理首页和「飞连内网」共用隧道状态。页面可见时，连接中或等待授权每 3 秒查询一次，稳定后每 30 秒查询一次。读取失败时显示「状态未知」和上次成功读取时间，5 秒后重试。

首页打开且隧道就绪时，Wayloom 通过飞连探测当前企业在 `corplink-rules.json` 中的 `tun_checks.company_url`，每分钟刷新一次，也可手动重试。结果区分 TCP 连接、HTTPS 的 TLS 握手和 HTTP 响应。未配置地址时不会发起请求。首页的探测失败不触发隧道重连。

容器的运行期探测地址（`FEILIAN_PROBE_URLS`）和控制面 CA 按企业识别码保存，切换企业时自动切换。未设置地址时禁用容器业务探测。只有配置了多个不同主机且连续三轮都无法建立 TCP 连接，探测才会触发重连。单个站点、证书或 HTTP 响应异常仅记录日志。

企业启用自签网关证书时，客户端从飞连官方 HTTPS 企业发现接口取得该企业的网关叶证书。连接动态节点 IP 时，客户端核对完整证书、有效期、服务器用途和 TLS 握手签名。网关证书只用于节点探测、建连和断开上报，企业门户和飞书登录仍按各自域名校验证书。已使用该模式的安装会在下次启动时重新查询证书。手工指定门户且仅使用本地 CA 的部署可以在飞连配置中设置 `"directory_gateway_tls": false`。

- 飞连的本机 SOCKS5 地址是 `127.0.0.1:1080`，授权与状态页位于 `http://127.0.0.1:18080/`。
- 在「飞连内网 → 内网分流规则」点击「从 GitLab 导入」，会按同版签名包校验清单。也可从发布页下载 `corplink-rules.json` 并选择「导入本地 JSON」。本地文件只校验格式和内容，请确认来源。预览默认勾选「保留本地额外网段」，取消勾选后以导入文件为准。查看增删差异后点击「保存并应用」。表单与 JSON 编辑同一份 `corplink-rules.json`，匹配公司地址的 TCP 走飞连、UDP 被拒绝，直连后缀单独匹配。选中条目后点击「复制为个人规则」可在 `profile.json` 中保留优先匹配的副本。[规则发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom-rules/-/releases)
- 在个人配置中添加 `{"tag":"corplink","server":"127.0.0.1","port":1080}`，把公司域名或网段的 `outbound` 设为 `corplink`。需要访问的公网域名可以继续使用其他节点。
- 源码入口的飞连启停、状态查询和登录守护使用同一套脚本和专用实例，已安装 App 可提供工具和镜像。用 `make watchdog enable` 注册守护后，它按保存的启停意图恢复服务。`make corplink stop` 停止飞连容器。`make corplink stop-all` 在专用实例没有其他运行容器时一并关闭该实例。

## 配置、凭据与运行数据

用户数据根目录在 macOS 为 `~/.wayloom`，在 Windows 为 `%USERPROFILE%\.wayloom`。下表中的路径均相对于该目录，子目录按需创建。

| 目录 | 读取 | 写入 |
| --- | --- | --- |
| `config/` | 个人配置、系统服务分类、飞连内网清单和面板偏好 | `profile.json`、`system-rules.json`、`corplink-rules.json`、`preferences.json` |
| `run/` | 桌面操作进度、取消标记和订阅重试时间 | 任务目录、`panel-state.json` 和 macOS 退出清理日志 `quit.log` |
| `rules/` | 已导入的签名规则包和回退记录 | 按 SHA-256 存储的 JSON 文件 |
| `run/service/` | 启动配置、规则缓存和服务恢复记录 | 运行配置、控制锁、已应用的状态和 Windows 系统代理恢复记录 |
| `run/sing-box/` | 用户态内核的工作目录 | 服务标记、规则集、内核数据库与日志 |
| `run/work/` | 跨进程工作文件 | macOS 测速套接字、Windows 校验文件和飞连虚拟机挂载的引导盘 |
| `run/webview/` | Windows 共享桌面的 WebView2 用户数据 | 窗口使用的浏览器配置和缓存 |
| `corplink/data/` | 企业配置、CA、设备身份和会话 | 保存企业配置和登录数据；Windows 按企业哈希分目录，来宾会话保存在对应数据盘 |
| `corplink/state/` | 企业选择、启停意图、探测设置、待清理记录 | 更新状态和企业设置；Windows 在 `companies/<hash>/login.dpapi` 保存当前用户加密的凭据 |
| `corplink/cache/` | 守护探测计数或 Windows 企业虚拟机日志 | 刷新计数或写入 `<hash>/vm.log` |
| `docker/` | macOS 的锁、镜像选择和飞连目录标识 | 协调服务操作、记录所用镜像和挂载目录 |
| `docker/colima/`、`docker/client/` | macOS 飞连专用实例和 Docker context | VM 系统盘和数据盘、客户端配置 |
| `docker/build/` | macOS 源码构建和容器测试 | 独立的 `wayloom-build` 虚拟机、来宾内的镜像层及 Docker 客户端配置 |
| `docker/qemu/<hash>/` | Windows 企业数据盘 | QEMU 持久化 `portable.ext4` |
| `cache/tmp/` | macOS 测速和诊断使用的匿名临时文件 | 创建后通过文件句柄读写，可在运行中删除整个用户数据根目录下的 `cache/` |
| `cache/downloads/packaging/` | macOS 打包依赖的压缩包 | 按 SHA-256 跨源码检出复用，任务在自己的工作目录校验和解压 |
| `cache/downloads/colima/` | 飞连和构建虚拟机共用的 Colima 基础镜像下载 | 首次建机在 `run/work/` 导入，成功后缓存压缩包，在 `docker/image-sources/` 记录当前工具版本对应的来源和摘要 |
| `cache/dist/` | 已结束测试、允许丢弃的安装包副本 | 正在测试、签名或发布的文件使用任务自己的目录 |
| `bin/` | 源码模式调用独立 CLI | 本机源码构建更新可执行文件；发行包从安装位置读取随包工具 |
| `dist/<版本>/` | 已正式发行的安装包和校验值 | 发布者按版本归档 |
| `release/` | 应用签名证书及口令、Sparkle 私钥和 GitLab 发布令牌 | 由发布者配置 |

macOS 飞连专用实例在每次冷启动、Docker 就绪后清理 APT 缓存，并对系统盘执行 TRIM 回收空间。同一次开机只清理一次。如需在来宾系统中手动安装软件，可先运行 `sudo apt-get update` 刷新索引。

新建实例会移除来宾系统中的 Buildx、Compose 和 Docker Model 客户端插件，并将持久化 journal 的目标上限设为 32 MiB。Wayloom 使用 Mac 端的 Compose 管理容器，源码构建使用独立的 `wayloom-build`。

`run/` 由应用管理，其中的恢复记录需要跨重启保留。Windows 使用 `run/service/system-proxy.json` 恢复系统代理。用户数据根目录下的 `cache/` 可在运行中清空，后续操作会按需重建。

macOS 在「系统设置 → 通用 → 登录项 → 后台 App 活动」用 Wayloom 开关管理随 App 注册的两个系统服务。管理服务处理配置和启停，TUN 服务运行 sing-box。首次安装需在系统设置中允许 Wayloom，并在应用的「TUN 后台服务」完成安装。升级旧版时，在用 TUN 会短暂交接，新服务通过路由和公网连通性检查后归档旧启动项。运行文件位于 `/private/var/db/io.wayloom.manager/` 和 `/private/var/db/io.wayloom.tun/`。家目录较长时，测速通过短路径链接访问 `run/work/` 中的套接字。Windows 的系统代理注册表和内核设备由平台管理。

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
- **换网后没有恢复。** 等待 Wi-Fi 或有线连接取得地址及默认路由，再执行 `make sing-box tun-on` 手动重试。到「网络诊断 → 运行日志」查看网卡、路由和必测网址结果。
- **显示「停止未完成」。** 在「本地代理」点击「重试清理」或再次执行停止命令。后台会核实自己接管的路由和系统代理。
- **飞连在等待授权。** 从「飞连内网」打开授权页。登录成功后用公司网址验证 SOCKS5 和分流。
- **macOS 应用更新。** Wayloom 默认每天从 GitLab 检查更新。在「设置 → 关于 Wayloom」可查看后台下载的版本、包大小和已用时间。网络中断后等 10 秒重试，最多自动重试两次，也可点「立即重试」。手动检查使用 Sparkle 的更新窗口查看下载进度。Sparkle 验证清单与安装包签名，待当前编辑或操作结束后安装并重启。自动检查可在同一设置页关闭。[发布说明](RELEASES.md)
- **升级后 TUN 后台待更新。** 从停止状态启动 TUN 时，Wayloom 会检查并更新过期的后台注册。如果旧版 TUN 仍在运行，请先在「本地代理」停止服务，再到「设置 → TUN 后台服务」点击「安装」。按 macOS 提示允许 Wayloom 后台活动并完成管理员授权，再启动代理。

## 从源码构建

macOS、Windows 的本地打包和 Windows CI 默认使用共享 React 界面。共享桌面需要 Go 1.26 或更高版本，以及 Node.js 24 和 npm。

| 构建入口 | 共享 React 界面（默认） | 显式选择原生界面 |
| --- | --- | --- |
| macOS | `make build app` | `WAYLOOM_SHARED_DESKTOP=0 make build app`（SwiftUI） |
| Windows PowerShell | `./scripts/package/windows.ps1 -OutputDirectory <新目录>` | 在同一命令加 `-SharedDesktop:$false`（WinForms） |
| Windows CI | 发布分支推送或手动触发 | 手动触发时取消勾选 `shared_desktop` |

macOS 的 `make build zip` 使用相同的界面选项。`make build desktop` 可单独构建共享桌面开发包。Windows 工作流将桌面程序、QEMU 和 Linux 运行环境组装后，验证桌面启动、代理、TUN 和企业数据恢复，再压缩为 ZIP。[Windows 构建与测试](.github/workflows/windows-release.yml)

在 Apple Silicon Mac 上准备 Xcode、Homebrew 和 Rust 1.89 或更高版本。App 和 Make 共用 Rust 控制程序。Make 优先使用已安装的 Wayloom，也可在没有安装 App 时从源码构建 CLI。

飞连在 `default` 实例运行。源码编译飞连镜像、打包和常规容器测试使用 `~/.wayloom/docker/build/` 下独立的 `wayloom-build` 实例。第一次需要构建时，脚本会以 2 个 CPU、4 GiB 内存、20 GiB 磁盘创建它，以后按需启动并复用镜像。已安装的 App 使用飞连时只需日常实例。

在登录钥匙串已解锁的 macOS 会话中，可单独运行 `bash tests/corplink-login.sh` 验证密码迁移、直接投递和清理。测试使用独立的钥匙串服务名、临时凭据和构建虚拟机，结束后删除测试项。

飞连 Dockerfile 固定 Debian Bookworm Slim 的多架构镜像摘要，让相邻客户端版本和回滚镜像共用基础层。更新 Debian 基础镜像时，在同一处替换同时包含 `linux/arm64` 和 `linux/amd64` 的镜像索引摘要。

```sh
make deps
make lint
make test all
make build app
```

`make build app` 在构建实例中准备飞连镜像，输出本机 ad-hoc 签名的 App 并打印路径。`make corplink build` 会把构建好的镜像导入日常实例，供飞连下次启动使用。完成后可在仓库中运行 `(source scripts/corplink/build-context.sh && use_build_colima_environment && colima stop --profile wayloom-build)` 释放内存，镜像和构建缓存会保留。

临时开发数据在 macOS 上位于 `/tmp/wayloom-<UID>/`，可用 `id -u` 查询当前 UID，在 Windows 上位于 `%TEMP%\wayloom\`。`build/<checkout>/` 保存编译缓存，`dist/` 保存候选安装包，`tmp/` 保存测试与打包临时文件。系统重启后，下次运行开发工具时会清理上一轮开机的临时产物。`make test tun` 使用隔离的 launchd 服务。`make test live URL=…` 会短暂停止本机飞连容器，检查真实守护恢复。

共享桌面的 macOS 正式包由 `make build zip` 生成到 `/tmp/wayloom-<UID>/dist/wayloom-arm64.zip`。发布者需在 `PATH` 中提供 `rcodesign`。打包和发布工具默认从 `~/.wayloom/release/` 读取 `wayloom.p12`（证书及私钥）、`signing.pass`（证书口令）、`ed25519.key`（Sparkle 更新签名私钥）和 `gitlab-token`（GitLab 发布令牌）。自定义目录只需将 `WAYLOOM_RELEASE_DIR` 设为该目录的绝对路径。脚本校验证书指纹、各可执行文件的架构和最低系统版本，以及 App 的签名。可用 `SING_BOX_SOURCE_DIR` 指定与固定内核对应的源码材料。

每个 macOS 更新都要递增 `packaging/macos/info.plist` 的 `CFBundleVersion`。打包脚本从 stable 读取并验证上一正式构建的签名清单和完整包，然后用 Sparkle 为相邻构建生成签名增量包。首次发布或 Sparkle 未生成适用的增量包时使用完整 ZIP。清单和产物位于 `/tmp/wayloom-<UID>/dist/`。在 macOS 图形会话执行 `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer bash scripts/dev-env.sh python3 tests/update_install.py` 可验证断线重试、增量下载和安装重启。

发布新的 macOS 构建时，把 `wayloom-arm64.zip`、本次清单引用的 `.delta` 文件和 `appcast.xml` 上传到项目 Generic Package Registry 的 `wayloom/<版本>/`，在同版本 GitLab Release 中链接 ZIP。将该版本设为最新后，在签名机运行 `python3 scripts/package/sync-update-feed.py`。它会核对完整包并匿名下载、验签清单引用的增量包，再更新 stable。软件包库已开启匿名拉取，后续上传到该库的文件也可匿名下载。[客户端更新清单](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/stable/appcast.xml)

macOS 和 Windows 的安装包使用同一提交和构建号，Windows 包通过 Windows 工作流验收。在最终安装包所在目录运行 `shasum -a 256 wayloom-arm64.zip wayloom-windows-x64.zip`，将两个 ZIP 和校验值发布到 GitLab。

运行依赖发布数据的 Rust 规则测试前，将 `WAYLOOM_TEST_RULE_PACK` 设为下载的 `wayloom-rules.json` 的绝对路径。默认使用同级仓库的 `../wayloom-rules/dist/wayloom-rules.json`。构建应用无需访问规则仓库。

共享桌面的 React 页面、Go/Wails 宿主和静态资源分别位于 `apps/desktop/frontend/`、`apps/desktop/backend/` 和 `apps/desktop/assets/`。宿主通过 `apps/cli/` 调用 Rust 核心 `core/`，配置、规则和导入由两端共用，系统控制器在 `core/src/platform/` 下按平台实现。原生面板在 `apps/macos/ui/` 和 `apps/windows/ui/`，macOS 更新与探测在 `apps/macos/updates/`、`apps/macos/health/`，Windows 会话、系统代理和虚拟机控制在 `apps/windows/platform/`。`providers/corplink/` 包含飞连运行时。在 Finder 里右击 Wayloom.app，选择「显示包内容」，即可在 Contents/Resources 中找到 sing-box 对应源码、Homebrew 配方、补丁、GPL 文本和 SBOM。[第三方组件声明](providers/corplink/NOTICE.md) · [sing-box 许可证](packaging/macos/GPL-3.0.txt)
