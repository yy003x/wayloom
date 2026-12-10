//! 容器网络命名空间内的接口与策略路由。
//!
//! 只有源地址为隧道地址的流量（SOCKS 出站连接和隧道内 DNS 都绑定该地址）查询专用路由表，
//! 其余流量（控制面 HTTPS、外层 UDP/TCP）仍走 main 表经 eth0 出去，不会形成环路。
//! 专用表的默认路由为 unreachable：不在 VPN 路由内的目标立即失败，而不是等待超时。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Context, Result};
use futures::TryStreamExt;
use ipnetwork::IpNetwork;
use rtnetlink::packet_route::route::RouteType;
use rtnetlink::packet_route::rule::{RuleAction, RuleAttribute};
use rtnetlink::{Handle, IpVersion, LinkUnspec, RouteMessageBuilder};

/// 隧道路由表编号。
pub const ROUTE_TABLE: u32 = 51820;
/// 策略规则优先级，早于 main 表（32766）。
pub const RULE_PRIORITY: u32 = 5180;

pub struct Plan {
    pub name: String,
    pub mtu: u32,
    pub v4: Ipv4Addr,
    pub v6: Option<Ipv6Addr>,
    pub routes: Vec<IpNetwork>,
}

/// 配置接口与路由，返回实际可用的 IPv6 地址（容器禁用 IPv6 时为 `None`）。
pub async fn configure(plan: &Plan) -> Result<Option<Ipv6Addr>> {
    let (connection, handle, _) = rtnetlink::new_connection().context("打开 netlink")?;
    tokio::spawn(connection);
    let index = link_index(&handle, &plan.name).await?;
    handle
        .link()
        .set(LinkUnspec::new_with_index(index).mtu(plan.mtu).up().build())
        .execute()
        .await
        .with_context(|| format!("设置 {} 的 MTU 并启用", plan.name))?;
    // 只加 /32 主机地址：main 表里不会出现指向隧道的网段路由。
    handle
        .address()
        .add(index, IpAddr::V4(plan.v4), 32)
        .replace()
        .execute()
        .await
        .context("设置隧道 IPv4 地址")?;
    let v6 = match plan.v6 {
        Some(v6) => match handle.address().add(index, IpAddr::V6(v6), 128).replace().execute().await {
            Ok(()) => Some(v6),
            Err(e) => {
                log::warn!("容器未启用 IPv6，忽略隧道 IPv6 地址: {e}");
                None
            }
        },
        None => None,
    };
    // 进程重启后命名空间可能沿用，先清除上次留下的规则。
    remove_rules(&handle, IpVersion::V4).await?;
    handle
        .rule()
        .add()
        .v4()
        .source_prefix(plan.v4, 32)
        .table_id(ROUTE_TABLE)
        .priority(RULE_PRIORITY)
        .action(RuleAction::ToTable)
        .execute()
        .await
        .context("添加 IPv4 策略规则")?;
    unreachable_default(&handle, false).await?;
    if let Some(v6) = v6 {
        remove_rules(&handle, IpVersion::V6).await?;
        handle
            .rule()
            .add()
            .v6()
            .source_prefix(v6, 128)
            .table_id(ROUTE_TABLE)
            .priority(RULE_PRIORITY)
            .action(RuleAction::ToTable)
            .execute()
            .await
            .context("添加 IPv6 策略规则")?;
        unreachable_default(&handle, true).await?;
    }
    for route in &plan.routes {
        let message = match route {
            IpNetwork::V4(n) => RouteMessageBuilder::<Ipv4Addr>::new()
                .destination_prefix(n.ip(), n.prefix())
                .output_interface(index)
                .table_id(ROUTE_TABLE)
                .build(),
            IpNetwork::V6(n) if v6.is_some() => RouteMessageBuilder::<Ipv6Addr>::new()
                .destination_prefix(n.ip(), n.prefix())
                .output_interface(index)
                .table_id(ROUTE_TABLE)
                .build(),
            IpNetwork::V6(_) => continue,
        };
        handle
            .route()
            .add(message)
            .replace()
            .execute()
            .await
            .with_context(|| format!("添加路由 {route}"))?;
    }
    Ok(v6)
}

async fn link_index(handle: &Handle, name: &str) -> Result<u32> {
    let link = handle
        .link()
        .get()
        .match_name(name.to_string())
        .execute()
        .try_next()
        .await
        .with_context(|| format!("查找接口 {name}"))?
        .with_context(|| format!("接口 {name} 不存在"))?;
    Ok(link.header.index)
}

async fn remove_rules(handle: &Handle, version: IpVersion) -> Result<()> {
    let mut rules = handle.rule().get(version).execute();
    let mut stale = Vec::new();
    while let Some(rule) = rules.try_next().await.context("读取策略规则")? {
        if rule.attributes.iter().any(|a| matches!(a, RuleAttribute::Table(t) if *t == ROUTE_TABLE)) {
            stale.push(rule);
        }
    }
    for rule in stale {
        handle.rule().del(rule).execute().await.context("删除旧策略规则")?;
    }
    Ok(())
}

async fn unreachable_default(handle: &Handle, v6: bool) -> Result<()> {
    let message = if v6 {
        RouteMessageBuilder::<Ipv6Addr>::new().table_id(ROUTE_TABLE).kind(RouteType::Unreachable).build()
    } else {
        RouteMessageBuilder::<Ipv4Addr>::new().table_id(ROUTE_TABLE).kind(RouteType::Unreachable).build()
    };
    handle.route().add(message).replace().execute().await.context("添加 unreachable 默认路由")
}
