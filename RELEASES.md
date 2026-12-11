# Wayloom 发布说明

## v1.1.0（待发布）

macOS 构建号为 32，可由 v1.0.4（构建 31）通过 Sparkle 升级。飞连启动时会恢复已迁移登录目录的服务锁，核对旧容器的数据挂载。macOS 和 Windows 的受管飞连进程会在启动时清理旧版本中断写入遗留的配置和 Cookie 临时文件。

本版正式安装包尚未发布。下列大小和 SHA-256 分别对应标题所列的已发布版本。

## 已发布安装包

### macOS Apple Silicon

**v1.0.4 · 构建 31**，支持 macOS 15.0 及以上。

修复飞连已有配置时，重新保存登录设置或切换企业会出现的 `jq: array … and object … cannot be added` 错误。本版沿用现有配置目录。升级后可以直接重试「保存并连接」，原有 `config.json` 可继续使用。

使用 v1.0.3 或 v1.0.2 构建 29 的用户，可在「设置 → 软件更新」点击「检查更新…」。首次安装或使用更早构建时，请手动下载安装包。DMG 使用项目离线自签证书，未经 Apple 公证。[下载 macOS 安装包](https://github.com/yy003x/wayloom/releases/download/v1.0.4/wayloom-arm64.dmg)

DMG 大小为 125,489,977 字节，SHA-256 为 `6cf3fd8470516d4cef6b30e2c96ff00c2f744bb29073357d229bd5eaecb17fff`。

### Windows 11 x64

**v1.0.2** 免安装包。完整解压后打开 `Wayloom.exe`。[下载 Windows x64 ZIP](https://github.com/yy003x/wayloom/releases/download/v1.0.2/wayloom-windows-x64.zip)

ZIP 大小为 126,259,481 字节，SHA-256 为 `afcc14ddf2faccc2cc675b7da5eadd57af21d09f88efa634bbc24133aa5a56f3`。
