# BoringTun 协议核心与飞连补丁

来源为 crates.io boringtun 0.7.1，源码提交 `051c9d47dc9c5cb36e461b7d36dcd673820dc98b`，发布包 SHA-256 为 `15dd6a8a89cbe8997f37ca0cf035e6ea4d64cd2ecea4aed83ffb9f99f7126939`。上游采用 BSD-3-Clause，见 LICENSE.md。

Wayloom 的飞连容器自行管理 TUN 和网络连接，只使用 BoringTun 的 Rust 协议库。此目录保留协议核心、时钟和核心测试；独立设备驱动、C/JNI 绑定与基准测试可在原版 [boringtun 0.7.1](https://crates.io/crates/boringtun/0.7.1) 中查阅。依赖版本由飞连工作区的 `Cargo.lock` 锁定。

协议补丁添加 `corplink` 特性，用 `BLAKE2s(BLAKE2s(CONSTRUCTION) || "CorpLink v1 vpn@feilian-----------")` 替换初始握手哈希。生产飞连默认开启该特性，标准 WireGuard 网关测试通过 `--no-default-features` 构建。密钥派生、加密、报文和计时器均沿用上游实现。
