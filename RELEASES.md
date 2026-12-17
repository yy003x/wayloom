# Wayloom 发布说明

## v1.0.0

Wayloom 提供 macOS 和 Windows 桌面面板，可按节点、出口组和分流规则将流量送往直连、个人代理或飞连内网。两端的个人配置均保存在用户主目录下的 `.wayloom/config/profile.json`。

| 平台 | 文件 | 使用方法 |
| --- | --- | --- |
| macOS 15.0 及以上，Apple Silicon | `wayloom-arm64.dmg` | 打开 DMG，把 Wayloom 拖入「应用程序」。 |
| Windows 11 x64 | `wayloom-windows-x64.zip` | 完整解压后打开 `Wayloom.exe`。使用 TUN 时以管理员身份运行。 |

macOS 构建号为 `33.1`，应用使用项目证书签名，未经 Apple 公证。macOS 自动更新使用 GitLab 的签名清单。Windows 便携包未使用 Authenticode 签名。

两个发布页均提供 DMG 和 ZIP，SHA-256 校验值见发布说明。[GitLab 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0) · [GitHub 发布页](https://github.com/yy003x/wayloom/releases/tag/v1.0.0)
