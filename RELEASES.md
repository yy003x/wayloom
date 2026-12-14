# Wayloom 发布说明

## GitLab v1.0.0 · macOS Apple Silicon

构建号为 33，支持 M 系列 Mac 和 macOS 15.0 及以上版本。共享桌面的代理概览集中显示流量入口、TUN 和 DNS 状态。可以搜索节点、出口组和分流规则，或从诊断页复制运行日志。

登录项目 GitLab 后下载 DMG，将 Wayloom 拖入「应用程序」。本版使用项目离线自签证书，未经 Apple 公证。[下载 macOS DMG](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0/downloads/wayloom-arm64.dmg)

`wayloom-arm64.dmg` 为 136,019,325 字节，SHA-256 为 `1f17b5f0c7cb3f418e5e4d367b9ea500d4904a57e4434bdd88a3f0eaeb113f1f`。[GitLab v1.0.0 发布页](https://gitlab.xiaoluxue.cn/yangyang/wayloom/-/releases/v1.0.0)

## 早期版本记录

### macOS Apple Silicon

**v1.0.4 · 构建 31**，支持 macOS 15.0 及以上。

修复飞连已有配置时，重新保存登录设置或切换企业会出现的 `jq: array … and object … cannot be added` 错误。本版沿用现有配置目录。升级后可以直接重试「保存并连接」，原有 `config.json` 可继续使用。

使用 v1.0.3 或 v1.0.2 构建 29 的用户，可在「设置 → 软件更新」点击「检查更新…」。首次安装或使用更早构建时，请手动下载安装包。DMG 使用项目离线自签证书，未经 Apple 公证。[下载 macOS 安装包](https://github.com/yy003x/wayloom/releases/download/v1.0.4/wayloom-arm64.dmg)

DMG 大小为 125,489,977 字节，SHA-256 为 `6cf3fd8470516d4cef6b30e2c96ff00c2f744bb29073357d229bd5eaecb17fff`。

### Windows 11 x64

**v1.0.2** 免安装包。完整解压后打开 `Wayloom.exe`。[下载 Windows x64 ZIP](https://github.com/yy003x/wayloom/releases/download/v1.0.2/wayloom-windows-x64.zip)

ZIP 大小为 126,259,481 字节，SHA-256 为 `afcc14ddf2faccc2cc675b7da5eadd57af21d09f88efa634bbc24133aa5a56f3`。
