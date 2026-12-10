# Wayloom v1.0.1 · Windows 11 x64

解压整个 ZIP 到本机目录，双击 `Wayloom.exe` 打开面板。右上角关闭按钮将窗口收起到通知区域，右键托盘图标选择「退出」会停止本地代理并释放系统代理。Windows 包没有 Authenticode 签名，可在 GitHub Release 核对下载文件的 SHA-256。

## 本地代理和 TUN

1. 打开「节点与规则」，从本地 Wayloom JSON、Clash YAML 或 HTTPS 订阅导入。确认预览并点击「保存配置」。也可直接编辑完整配置，包中的 `profile.routing.example.json` 给出了飞连、个人代理和直连的配置示例。请将示例服务器和公司域名替换为真实值。
2. 打开「本地代理」，按需选择 Windows 系统代理或 TUN，保存入口设置后启动。默认 HTTP/SOCKS5 端口为 `127.0.0.1:2080`。系统代理在当前用户会话生效。开始时已有手动代理或 PAC 的，请先决定是否切换。
3. TUN 模式需先退出托盘程序，再以管理员身份启动 `Wayloom.exe`。停止时退出该次内核进程。切换网络后若连接中断，可在面板停止并重新启动。修改配置期间请先停止代理。
4. 「活动连接」可查看内核报告的域名和出口链，「运行日志」可查看内核启动或连接失败的原因。配置、运行数据和日志保存在当前用户的 `%LOCALAPPDATA%\Wayloom`。配置包含节点凭据和私有订阅地址。

## 飞连内网

飞连使用包内的 Linux x64 镜像。在 Windows 安装 Docker Desktop，完成首次配置并选择 WSL 2 Linux 容器引擎。此后点击「启动飞连」会按需打开 Docker Desktop。首次启用 WSL 可能需要系统管理员权限及重启。普通本地代理可独立启动。[Docker Desktop WSL 2 安装说明](https://docs.docker.com/desktop/features/wsl/)

1. 在「飞连内网」填企业识别码并点击「启动飞连」。Wayloom 在本机 `desktop-linux` 引擎载入随包镜像，为当前 Windows 用户启动独立 Compose 项目。SOCKS5 和授权页只发布到回环地址。
2. 「飞书授权」会在需要时打开浏览器。企业启用飞连 v1 密码登录且账号无需额外验证时，可选「账号密码」，输入用户名、手机号或邮箱及密码后启动。同一企业下次启动时两项都留空即可复用。密码保存在本机 Docker Desktop 的专用数据卷中，容器只读挂载，能管理 Docker 的用户可以读取。更新凭据、改用飞书授权或切换企业会清除旧密码。会话过期后容器会自动重登，凭据被拒绝或需要额外验证时暂停。
   企业使用自签网关证书时，Linux 容器通过官方 HTTPS 企业发现服务取得本企业的网关证书，用于校验动态节点。面板显示「隧道就绪」后，在「测试内网」输入公司网址，可验证经飞连 SOCKS5 访问的实际 HTTP 响应。
3. 需要整机分流时，在个人配置中添加指向 `127.0.0.1:1080` 的 SOCKS5 节点，并将公司域名或网段的出口指定为该节点。飞连 SOCKS5 支持 TCP 连接。
4. 「停止飞连」停止本用户的容器并保留登录状态。退出托盘后，已启动的飞连容器继续运行。更换企业前先停止飞连，每个企业使用独立数据目录。

## 构建

Windows x64 托盘使用系统 .NET Framework 和 WinForms，命令行与 Mac 共用 Rust 配置和导入代码。Windows 构建入口为 `scripts/package/windows.ps1`。Linux x64 飞连镜像来自 `providers/corplink` 的 Dockerfile。完整打包和验证见 `.github/workflows/windows.yml`，对应源码及版本位于 ZIP 的 `source` 目录。
