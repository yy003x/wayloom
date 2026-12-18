# Wayloom 发布说明

## v1.0.0（构建 1）

Wayloom 首个正式版本，支持本地代理、TUN、服务分流和飞连内网。飞连内网支持从 GitLab 匿名导入规则并预览差异。[下载内网规则 JSON](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom-rules/stable/corplink-rules.json)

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

两个安装包的 SHA-256 校验值见发布页。[GitLab 首版](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0) · [GitHub 首版](https://github.com/yy003x/wayloom/releases/tag/v1.0.0)
