# Wayloom v1.0.2

## macOS Apple Silicon

[下载 wayloom-arm64.dmg](https://github.com/yy003x/wayloom/releases/download/v1.0.2/wayloom-arm64.dmg) · [使用说明](https://github.com/yy003x/wayloom/blob/v1.0.2/README.md)

支持 macOS 15.0 及以上，Build 28，内置 sing-box 1.14.8。打开 DMG，将 Wayloom 拖入「应用程序」。升级前请保存正在编辑的配置并退出旧版。

安装窗口只显示 Wayloom.app 和 Applications。右击已安装的 App，选择「显示包内容」，即可在 `Contents/Resources/sing-box-source.tar.gz` 中找到内核源码、Homebrew 构建配方和补丁。

飞连支持飞书授权，以及企业开放的 v1 账号密码登录。企业下发的网关证书用于校验动态节点。正式包使用项目离线自签证书 `Wayloom Public Release`，未经 Apple 公证。[Apple 首次打开说明](https://support.apple.com/zh-cn/102445)

DMG 共 123,797,166 字节，SHA-256 为 `1d57d4c5a3a11a35349094d65c6cbc9034276839eb5c53a6127c3d6e0a01ad0f`。

## Windows 11 x64

[下载 wayloom-windows-x64.zip](https://github.com/yy003x/wayloom/releases/download/v1.0.2/wayloom-windows-x64.zip) · [Windows 使用说明](https://github.com/yy003x/wayloom/blob/v1.0.2/packaging/windows/README.md)

将 ZIP 完整解压后双击 `Wayloom.exe`。飞连运行环境已内置，无需安装 Docker Desktop 或启用 WSL。只在使用整机 TUN 时需要以管理员身份启动。Windows 程序未做 Authenticode 签名。

在「飞连内网」中填写企业识别码，选择飞书授权或账号密码。选择账号密码时，凭据由当前 Windows 用户加密保存，飞连启动时通过专用管道读取。从 Docker 版迁移时请先停止旧版，再重新输入密码。
