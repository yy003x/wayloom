# Wayloom 发布说明

## v1.0.2

- 在「飞连内网」中按 GitLab 标签导入公司规则，也可导入本地 JSON。核对域名和 IP 网段的增删后点击「保存并应用」，清单独立保存在 `corplink-rules.json`。
- 规则分流按个人规则、公司内网规则、普通导入规则、系统规则的顺序匹配。可将公司清单中的单个条目复制为个人规则。
- macOS 关闭 TUN 时立即显示进度，在路由释放且本地代理就绪后显示成功。升级后如提示 TUN 后台需要更新，请在「设置 → TUN 后台服务」点击「安装」。

macOS 15 及以上的 Apple Silicon 设备下载 `wayloom-arm64.zip`，Windows 11 x64 下载 `wayloom-windows-x64.zip`。安装包及 SHA-256 校验值见 [GitLab](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.2) 或 [GitHub](https://github.com/yy003x/wayloom/releases/tag/v1.0.2)。

## v1.0.1

- 新增 Anthropic、Models、General、Leisure 和 Checks 五个服务组。导入节点后可跟随个人代理组，也可为单个服务指定节点。
- 支持表单和 JSON 两种配置编辑方式。可按域名或 IP 查询命中的规则与出口，并在活动连接中查看实际路径。
- 刷新订阅保留个人分流选择。订阅返回空节点列表时，需要手动确认才能移除已有节点。
- macOS 改为菜单栏常驻，隐藏程序坞图标，并实时显示更新检查结果。使用旧版 TUN 后台时，请到「设置 → TUN 后台服务」点击「安装」。

macOS 15 及以上的 Apple Silicon 设备下载 `wayloom-arm64.zip`，Windows 11 x64 下载 `wayloom-windows-x64.zip`。安装包及 SHA-256 校验值见 [GitLab](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.1) 或 [GitHub](https://github.com/yy003x/wayloom/releases/tag/v1.0.1)。

## v1.0.0

Wayloom 首个正式版本，支持在 macOS 和 Windows 上管理代理节点、配置分流规则和连接飞连内网。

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

### SHA-256

```text
1d1d7d910dc6db5e7def0aed1cc362efb64048064313c7524cebb6678fe67046  wayloom-arm64.zip
af518b3d00d8a1d9c4554cad2d3062fc6c4b145ce4e432ddc319939c3513c4c1  wayloom-windows-x64.zip
```
