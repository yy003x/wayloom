# Wayloom 发布说明

## v1.0.3（构建 7）

本次在 GitLab 发布 macOS 15 及以上版本的 Apple Silicon 安装包，暂未提供 Windows 安装包。

- 代理首页单独显示飞连出口状态，可直接启动飞连、重试企业站点探测。探测结果区分代理协商、TCP 连接、TLS 握手和 HTTP 响应。
- 从 GitLab 导入的企业探测地址随飞连内网清单保存，重启后保留。切换企业时，Wayloom 会切换到对应企业的探测地址。
- 单个站点故障、证书错误或 HTTP 异常不再触发整条飞连隧道重连。容器配置了多个不同主机时，连续三轮都无法建立 TCP 连接才会触发探测重连。
- macOS 企业密码登录改用登录钥匙串。下次启动飞连时自动迁移旧凭据。重建虚拟机导致主机公钥变化时需要重新配置登录，飞书授权不受影响。
- macOS 的 TUN 后台服务由 Wayloom.app 统一管理。安装或切换代理期间，状态轮询会跳过繁忙的配置锁，减少超时误报。卸载会清理安装中断留下的后台登记和文件。
- macOS 自动更新支持增量下载和下载中断重试。旧版本无法使用增量包时仍可下载完整安装包。

## v1.0.1（构建 5）

- 修复 macOS 开启 TUN 后直连测速可能超时的问题。「出口测速」和网站延迟测试现在通过物理网卡解析目标域名。
- 五个系统服务组共用直连、个人组和节点列表。勾号显示当前选择，「默认」标出跟随默认时会使用的出口。
- 从 GitLab 导入系统服务规则时，下载和校验成功后才替换本地清单。分文件保存会检查外部修改，避免覆盖刚在其他编辑器中保存的规则。
- 改进 macOS 强制停止时的 TUN 清理，以及 Windows 会话异常退出后的系统代理恢复。

## v1.0.0（构建 4）

Wayloom 支持本地代理、TUN、服务分流和飞连内网。飞连内网支持从 GitLab 匿名导入规则并预览差异。[下载内网规则 JSON](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom-rules/stable/corplink-rules.json)

- 首次安装 TUN 或启动飞连时可查看当前阶段和已用时间，并可强制停止。macOS 还会显示随包飞连镜像的传送进度。
- 右键点击菜单栏或系统托盘图标，选择「退出 Wayloom（强制停止所有任务）」可在任务运行时退出。使用该操作会放弃未保存的编辑。
- 代理上游 DNS 默认使用 UDP `223.5.5.5`。在「设置 → 代理上游 DNS」可以选择跟随当前网络、自定义 UDP 或 HTTPS，点击「应用 DNS」后生效。升级会保留已有的自定义设置。
- macOS 飞连容器和 Windows 飞连虚拟机启动时使用 `223.5.5.5` 解析认证域名。在 macOS 上，下次启动飞连时会更新已有容器的 DNS 配置。
- 在「分流规则 → 规则总览」查询网址、域名或 IP，可查看匹配顺序、需要 DNS 或运行时规则集确认的候选，以及活动连接的实际路径。点击「检测出口 IP」才会通过所选出口向 Cloudflare 发起请求。
- 系统服务分类保存在独立的 `system-rules.json`，飞连内网保存在 `corplink-rules.json`。升级保留已有规则及出口选择。规则模式依次匹配个人规则、飞连内网、普通导入、模板和系统服务，最后使用兜底出口。
- 节点列表支持直接进入编辑器，切换到规则页再返回时会保留草稿和正在编辑的节点。
- 系统服务和飞连规则均从 GitLab 的 `stable` 规则包导入。新版服务清单分为 Anthropic、AI 模型、大陆网站、海外网站和其他。可在「分流规则 → 系统服务」预览或编辑，点击「保存并应用」后生效。

## v1.0.3 安装

| 平台 | 发布附件 | 安装 |
| --- | --- | --- |
| macOS 15 及以上 · Apple Silicon | `wayloom-arm64.zip` | 解压，将 `Wayloom.app` 拖入「应用程序」，按下方说明首次打开。 |

### macOS 首次打开

macOS 版使用项目证书签名，未经 Apple 公证。在「终端」执行以下命令，校验签名后移除 Wayloom 的下载隔离标记并打开应用。

```sh
app=/Applications/Wayloom.app
/usr/bin/codesign --verify --deep --strict -R='identifier "io.localproxy.app" and certificate leaf = H"3D41E9D359E0AF88CBFB676C2E2A1934A9983C8F"' "$app" &&
  /usr/bin/xattr -drs com.apple.quarantine "$app" &&
  /usr/bin/open "$app"
```

安装包的 SHA-256 校验值见 [v1.0.3 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.3)。
