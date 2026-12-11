//! 飞连控制面：TPS 与账号密码登录、节点选择、获取 WireGuard 配置与断开上报。
//! 协议细节（接口、签名、cookie 约定）参考 corplink-rs 的逆向结果，按本项目的需求实现。

pub mod api;
pub mod auth_web;
pub mod config;
mod gateway_tls;
pub mod login;
pub mod session;
mod sign;
mod totp;
pub mod vpn;
