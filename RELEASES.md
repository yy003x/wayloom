# Wayloom 发布说明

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
