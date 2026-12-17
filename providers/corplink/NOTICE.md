# 来源与许可证

本仓库的代码按 GPL-2.0 发布，许可证全文见 [LICENSE](LICENSE)。

客户端（`crates/`）不包含第三方源码；`vendor/boringtun` 保存 boringtun 0.7.1 及飞连握手标识补丁。飞连协议的接口、请求签名、cookie 约定与 Central IPNats 报文格式参考了以下项目的逆向结果，代码按本项目需求重新实现：

| 项目 | 参考的版本 | 许可证 |
| --- | --- | --- |
| [PinkD/corplink-rs](https://github.com/PinkD/corplink-rs) | `ac25703e0c8c937a91b13081b4125dbd7dbc7525`（0.5.6） | GPL-2.0 |
| [PinkD/wireguard-go](https://github.com/PinkD/wireguard-go)（`libwg` 分支，派生自 WireGuard 的 wireguard-go） | `8936d2de0f2587fabeff9be7053eaef719d506d7` | MIT |

构建镜像时下载的 Rust crate 由 `Cargo.lock` 固定版本，各自适用其许可证。其中 WireGuard 协议实现 [boringtun](https://github.com/cloudflare/boringtun)（版本锁定为 0.7.1）为 BSD-3-Clause，已固定在 `vendor/boringtun`，补丁与来源见 [说明](vendor/boringtun/FEILIAN.md)，许可证见 [LICENSE.md](vendor/boringtun/LICENSE.md)。Wayloom 的 macOS 安装包附带生产镜像及 Colima、Lima、Docker CLI、Compose 和 sing-box。集成测试专用的 iproute2 与 wireguard-tools 位于测试镜像。
