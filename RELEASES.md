# Wayloom v1.0.0

Wayloom 是 Apple Silicon Mac 的菜单栏网络分流工具。你可以让指定应用使用本地代理，也可以接管整机流量，按域名和网段选择个人代理、飞连内网或直连。

**Apple Silicon（M 系列） · macOS 15.0 及以上 · Build 26 · sing-box 1.14.8**

[下载 wayloom-arm64.dmg](https://github.com/yy003x/wayloom/releases/download/v1.0.0/wayloom-arm64.dmg) · [完整使用手册](https://github.com/yy003x/wayloom/blob/v1.0.0/README.md) · [分流配置示例](https://github.com/yy003x/wayloom/blob/v1.0.0/config/sing-box/profile.routing.example.json)

## 这个版本可以做什么

- **选择代理范围。** 需要按应用接入时，指定本地 HTTP 或 SOCKS5 端口。需要系统接管时，可以启用 macOS 系统代理或 TUN 虚拟网卡。有线和 Wi-Fi 切换后，后台会重新核对物理出口和路由。
- **配置节点和分流。** 支持 SOCKS5、HTTP、Shadowsocks、Trojan 和 VLESS。可以导入 Wayloom JSON、Clash/Mihomo YAML 或 HTTPS 订阅，使用手动选择组、自动测速组、个人规则和大陆直连模板。
- **控制 DNS。** 代理上游可跟随当前网络，或使用指定的 UDP DNS 或 HTTPS DNS。TUN 可以通过 Fake-IP 按域名分流，也可配置需要真实 IP 的例外域名。
- **核实实际出口。** 分别查询所选节点和本机直连的公网 IP。在活动连接里查看网站的出口链。网站延迟用 HTTP HEAD 测量，上下行测速单独进行。
- **访问公司内网。** 通过随包提供的飞连环境完成企业授权，将公司域名或网段导向本机飞连 SOCKS5 端口。
- **管理个人配置。** 节点密码、UUID 和订阅地址保存在 `~/.config/wayloom/` 下的个人文件中。可清理的用户侧运行数据位于 `~/.cache/wayloom/`。导出的分享配置会省略节点密码、UUID 和订阅信息。

## 下载与安装

1. 下载 `wayloom-arm64.dmg`，在终端运行下面的命令核对文件。
2. 打开映像，将 `Wayloom.app` 拖入「应用程序」。安装包使用项目离线自签证书，未经 Apple 公证。如果首次打开时系统提示验证开发者，请核对校验值，再按 Apple 的说明为这款 App 单独批准打开。[Apple 首次打开说明](https://support.apple.com/zh-cn/102445)
3. 从菜单栏打开「节点规则」，导入自己的节点或订阅。在「本地代理」启动后，可从 `127.0.0.1:2080` 接入。首次启用 TUN 需要管理员批准。

```sh
shasum -a 256 ~/Downloads/wayloom-arm64.dmg
```

| 下载文件 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `wayloom-arm64.dmg` | 122,699,673 | `ad4bc0d8eb6d136ada0aa7287ea4655ac1f9619d400155bc4ecb286cf1cc86fc` |

发行证书名称为 `Wayloom Public Release`，证书 SHA-1 指纹为 `3D41E9D359E0AF88CBFB676C2E2A1934A9983C8F`。DMG 根目录包含与内置 sing-box 对应的源码、构建配方和补丁。
