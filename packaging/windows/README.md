# Wayloom · Windows 11 x64

解压整个 ZIP 到本机目录，双击 `Wayloom.exe` 打开面板。右上角关闭按钮将窗口收起到通知区域，右键托盘图标选择「退出」会停止本地代理并释放系统代理。Windows 包没有 Authenticode 签名，可在 GitHub Release 核对下载文件的 SHA-256。

## 本地代理和 TUN

1. 打开「节点与规则」，从本地 Wayloom JSON、Clash YAML 或 HTTPS 订阅导入。确认预览并点击「保存配置」。也可直接编辑完整配置。从此源码构建的包中，个人分流示例为 `profile.example.json`，已发布的 v1.0.2 免安装包中为 `profile.routing.example.json`。请将示例服务器和公司域名替换为真实值。
2. 打开「本地代理」，按需选择 Windows 系统代理或 TUN，保存入口设置后启动。默认 HTTP/SOCKS5 端口为 `127.0.0.1:2080`。系统代理在当前用户会话生效。开始时已有手动代理或 PAC 的，请先决定是否切换。
3. TUN 模式需先退出托盘程序，再以管理员身份启动 `Wayloom.exe`。停止时退出该次内核进程。切换网络后若连接中断，可在面板停止并重新启动。修改配置期间请先停止代理。
4. 「活动连接」可查看内核报告的域名和出口链，「运行日志」可查看内核启动或连接失败的原因。个人配置位于 `%USERPROFILE%\.wayloom\config\profile.json`，服务状态在 `config\service`，内核日志和数据库在 `cache\sing-box`。首次启动会导入旧版 `%LOCALAPPDATA%\Wayloom` 的配置和企业数据盘。配置包含节点凭据和私有订阅地址。

## 飞连内网

免安装包内置 QEMU 和可启动的 Linux x64 飞连环境。完整解压即可使用，无需安装 Docker Desktop、启用 WSL、启用硬件虚拟化或重启 Windows。飞连本地 SOCKS5 可用普通用户启动。只使用本地代理时，飞连运行环境不会启动。

1. 在「飞连内网」填企业识别码并点击「启动飞连」。Wayloom 在后台启动专用虚拟机，SOCKS5 和授权页只监听本机回环地址。从 Docker 版迁移时，先在旧版停止飞连并退出。免安装版首次启动该企业时会读取已有的飞连配置、企业 CA 和登录数据。
2. 企业支持账号密码登录时，可选择「账号密码」输入本人凭据。凭据由 Windows 当前用户加密保存，启动时经专用管道交给虚拟机。下次使用同一企业时，两项都留空即可复用。更换账号或登录方式请先停止飞连。从 Docker 版迁移时，账号密码需重新输入。选择飞书登录后，出现「等待本人授权」时，在自动打开的浏览器中完成企业授权。也可点击「打开授权页」。隧道就绪后，用「测试内网」访问一个真实企业网址，查看 HTTP 响应。
3. 需要整机分流时，在个人配置中添加指向 `127.0.0.1:1080` 的 SOCKS5 节点，并将公司域名或网段的出口指定为该节点。飞连 SOCKS5 支持 TCP 连接。
4. 点击「停止飞连」或退出托盘时，Wayloom 会断开隧道并关闭虚拟机。关闭面板窗口会收起到托盘，可继续使用飞连。每个企业的登录数据保存在当前用户目录中的独立数据盘，更换企业前先停止飞连。若启动失败，可根据面板提示查看`%USERPROFILE%\.wayloom\corplink\cache\<企业哈希>\vm.log`。

## 构建

`scripts/package/windows.ps1` 默认构建 React 桌面，需要 Go、Node.js 和 npm。运行时使用 WebView2 和随包的 .NET Framework 平台程序。加 `-SharedDesktop:$false` 可构建 WinForms 原生面板。两种界面与 macOS 共用 Rust 配置和导入代码。Linux x64 飞连程序由 `providers/corplink` 构建，通过 `scripts/package/windows-guest.sh` 制作启动镜像。QEMU 及其 DLL 来自 MSYS2，组件版本和许可随包保存在 `corplink-vm/licenses`。完整打包和验证见 `.github/workflows/windows.yml`，Wayloom 对应源码位于 ZIP 的 `source` 目录。
