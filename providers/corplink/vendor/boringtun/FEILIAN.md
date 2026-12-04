# 飞连握手兼容补丁

来源为 crates.io boringtun 0.7.1，源码提交 `051c9d47dc9c5cb36e461b7d36dcd673820dc98b`，发布包 SHA-256 为 `15dd6a8a89cbe8997f37ca0cf035e6ea4d64cd2ecea4aed83ffb9f99f7126939`。上游采用 BSD-3-Clause，见 LICENSE.md。

补丁仅添加 `corplink` 特性，用 `BLAKE2s(BLAKE2s(CONSTRUCTION) || "CorpLink v1 vpn@feilian-----------")` 替换初始握手哈希；密钥派生、加密、数据包和计时器保持上游实现。标识与旧版 PinkD/wireguard-go 的 corplink/const.go 一致。生产 feilian 默认开启该特性；标准 WireGuard 内核网关测试通过 `--no-default-features` 构建测试程序，不将该测试程序用于部署。
