# Wayloom 发布说明

## v1.0.0（构建 3）

Wayloom 支持本地代理、TUN、服务分流和飞连内网。飞连内网支持从 GitLab 匿名导入规则并预览差异。[下载内网规则 JSON](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom-rules/stable/corplink-rules.json)

- 首次安装 TUN 或启动飞连时可查看当前阶段和已用时间，并可强制停止。macOS 还会显示随包飞连镜像的传送进度。
- 右键点击菜单栏或系统托盘图标，选择「退出 Wayloom（强制停止所有任务）」可在任务运行时退出。使用该操作会放弃未保存的编辑。
- 代理上游 DNS 默认使用 UDP `223.5.5.5`。在「设置 → 代理上游 DNS」可以选择跟随当前网络、自定义 UDP 或 HTTPS，点击「应用 DNS」后生效。升级会保留已有的自定义设置。
- macOS 飞连容器和 Windows 飞连虚拟机启动时使用 `223.5.5.5` 解析认证域名。在 macOS 上，下次启动飞连时会更新已有容器的 DNS 配置。
- 在「分流规则 → 规则总览」查询网址、域名或 IP，可查看匹配顺序、需要 DNS 或运行时规则集确认的候选，以及活动连接的实际路径。点击「检测出口 IP」才会通过所选出口向 Cloudflare 发起请求。
- 系统服务支持 Mainland、Overseas 和 Other 分类。Overseas 支持个人出口组，恢复备份时按导入策略保留服务选择和组成员。规则或 DNS 使用共用出口时，可在「代理策略」调整。
- 节点列表支持直接进入编辑器，切换到规则页再返回时会保留草稿和正在编辑的节点。
- 在「分流规则 → 系统服务」可导入包含 Anthropic 域名的规则包 2.0.1。[下载系统服务规则](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom-rules/2.0.1/system_rules.json)

| 平台 | 发布附件 | 安装 |
| --- | --- | --- |
| macOS 15 及以上 · Apple Silicon | `wayloom-arm64.zip` | 解压，将 `Wayloom.app` 拖入「应用程序」，按下方说明首次打开。 |
| Windows 11 x64 · 需要 WebView2 运行时 | `wayloom-windows-x64.zip` | 完整解压，打开 `Wayloom.exe`。使用 TUN 时以管理员身份运行。 |

### macOS 首次打开

macOS 版使用项目证书签名，未经 Apple 公证。在「终端」执行以下命令，校验签名后移除 Wayloom 的下载隔离标记并打开应用。

```sh
app=/Applications/Wayloom.app
/usr/bin/codesign --verify --deep --strict -R='identifier "io.localproxy.app" and certificate leaf = H"3D41E9D359E0AF88CBFB676C2E2A1934A9983C8F"' "$app" &&
  /usr/bin/xattr -drs com.apple.quarantine "$app" &&
  /usr/bin/open "$app"
```

两个安装包的 SHA-256 校验值见发布页。[GitLab 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0)
