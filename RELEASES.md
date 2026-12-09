# Wayloom v1.0.1

Wayloom 是 Mac 上的菜单栏网络分流工具，可按域名和网段将流量送往个人代理、飞连内网或直连。

**Apple Silicon（M 系列） · macOS 15.0 及以上 · Build 27 · sing-box 1.14.8**

[下载 wayloom-arm64.dmg](https://github.com/yy003x/wayloom/releases/download/v1.0.1/wayloom-arm64.dmg) · [使用手册](https://github.com/yy003x/wayloom/blob/v1.0.1/README.md) · [分流配置示例](https://github.com/yy003x/wayloom/blob/v1.0.1/config/sing-box/profile.routing.example.json)

## 更新内容

- **局域网 DNS。** 可在「节点规则 → 可视化编辑 → 基础 → DNS」填写需要探测的完整主机名，名单默认为空。每次探测最多等待 250 毫秒。只有同一地址族的应答全部属于内网网段时才直连，未命中时继续按原域名分流。
- **代理状态。** 服务通过启动或切换检查后，Wayloom 才记录配置已生效。如果写入记录时意外退出，下次打开会继续完成写入。
- **导入预览。** 应用前可选择代理模式，查看该模式下实际生效的规则数。默认出口跟随选择器时，预览会分别显示配置默认成员和可读取的当前运行成员。
- **飞连内网。** 内网健康探测地址和控制面 CA 按企业识别码保存。切换企业后使用对应企业的设置，切回时会恢复原设置。

## 下载与更新

1. 下载 `wayloom-arm64.dmg`。已有用户也可在 App 中检查更新。运行下面的命令可核对下载文件的 SHA-256。
2. 打开映像，将 `Wayloom.app` 拖入「应用程序」。升级时先保存编辑中的配置并退出旧版界面，再替换 App。个人配置保存在 `~/.config/wayloom/`。
3. 从「应用程序」打开 Wayloom。安装包沿用项目离线自签证书，未经 Apple 公证。系统提示验证开发者时，可核对下方校验值后，为 Wayloom 单独批准打开。已启用 TUN 的用户看到后台更新提示时，按 macOS 提示授权即可。[Apple 首次打开说明](https://support.apple.com/zh-cn/102445)

```sh
shasum -a 256 ~/Downloads/wayloom-arm64.dmg
```

| 下载文件 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `wayloom-arm64.dmg` | 122,650,210 | `1a554889dda75b8d724cd6b41186f1e14870f705b0c1b922207436f4e29e6d87` |

发行证书名称为 `Wayloom Public Release`，证书 SHA-1 指纹为 `3D41E9D359E0AF88CBFB676C2E2A1934A9983C8F`。DMG 根目录包含与内置 sing-box 对应的源码、构建配方和补丁。
