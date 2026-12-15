# Wayloom 发布说明

## GitLab v1.0.1 · macOS Apple Silicon

构建号为 34，支持 M 系列 Mac 和 macOS 15.0 及以上版本。Wayloom 从固定的 GitLab 地址检查更新，无需登录。Sparkle 验证清单和安装包的签名，完成当前编辑或操作后自动安装并重启。[下载 v1.0.1 DMG](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/1.0.1/wayloom-arm64.dmg) · [GitLab v1.0.1 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.1)

`wayloom-arm64.dmg` 为 136,018,511 字节，SHA-256 为 `28291d246e61ef8b783a12e4d774adecedea57c9613f1c2c03520cd6e3b6c752`。

## GitLab v1.0.0 · macOS Apple Silicon

构建号为 33，支持 M 系列 Mac 和 macOS 15.0 及以上版本。共享桌面的代理概览集中显示流量入口、TUN 和 DNS 状态。可以搜索节点、出口组和分流规则，或从诊断页复制运行日志。

下载 DMG，将 Wayloom 拖入「应用程序」。本版使用项目离线自签证书，未经 Apple 公证。[免登录下载 macOS DMG](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/1.0.0/wayloom-arm64.dmg)

`wayloom-arm64.dmg` 为 136,019,325 字节，SHA-256 为 `1f17b5f0c7cb3f418e5e4d367b9ea500d4904a57e4434bdd88a3f0eaeb113f1f`。[GitLab v1.0.0 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0)

**验证从 v1.0.0 自动升级。** 首发 DMG 内置的更新地址需要登录 GitLab。另附的构建 33 验证包将同一应用的更新地址改为免登录地址，并用相同的发行证书重新签名。退出已运行的 Wayloom，把验证包里的 App 拖到可写目录，从该目录打开。在「设置 → 关于 Wayloom」开启「自动检查并下载更新」，点击「检查更新」。应用重启后在这里确认版本。[下载 v1.0.0 更新验证包](https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/1.0.0/wayloom-arm64-update-test.dmg)

`wayloom-arm64-update-test.dmg` 为 136,019,309 字节，SHA-256 为 `8c6e819b0b4a85932b1b52bbe3439fe8da6cfd611f41ceee9b843f6a94a52db6`。

## 早期版本记录

### macOS Apple Silicon

**v1.0.4 · 构建 31**，支持 macOS 15.0 及以上。

修复飞连已有配置时，重新保存登录设置或切换企业会出现的 `jq: array … and object … cannot be added` 错误。本版沿用现有配置目录。升级后可以直接重试「保存并连接」，原有 `config.json` 可继续使用。

使用 v1.0.3 或 v1.0.2 构建 29 的用户，可在「设置 → 软件更新」点击「检查更新…」。首次安装或使用更早构建时，请手动下载安装包。DMG 使用项目离线自签证书，未经 Apple 公证。[下载 macOS 安装包](https://github.com/yy003x/wayloom/releases/download/v1.0.4/wayloom-arm64.dmg)

DMG 大小为 125,489,977 字节，SHA-256 为 `6cf3fd8470516d4cef6b30e2c96ff00c2f744bb29073357d229bd5eaecb17fff`。

### Windows 11 x64

**v1.0.2** 免安装包。完整解压后打开 `Wayloom.exe`。[下载 Windows x64 ZIP](https://github.com/yy003x/wayloom/releases/download/v1.0.2/wayloom-windows-x64.zip)

ZIP 大小为 126,259,481 字节，SHA-256 为 `afcc14ddf2faccc2cc675b7da5eadd57af21d09f88efa634bbc24133aa5a56f3`。
