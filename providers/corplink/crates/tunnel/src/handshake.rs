//! 握手监控：隧道长时间没有完成 WireGuard 握手时让进程退出，由 Docker 的
//! `restart: unless-stopped` 重建连接。只记录诊断所需的字段，不含密钥或 cookie。

use std::future::Future;
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime};

/// 检查周期。超时最多晚一个周期被发现：从最后一次握手到退出不超过
/// `HANDSHAKE_TIMEOUT + CHECK_INTERVAL` = 255 秒。
pub const CHECK_INTERVAL: Duration = Duration::from_secs(15);

/// 超时阈值。正常握手间隔最大约 135 秒；WireGuard 在 180 秒（REJECT_AFTER_TIME）后作废
/// 旧密钥，换密钥重试持续到约 210 秒（再加 REKEY_ATTEMPT_TIME 的余量）。超过 240 秒仍未
/// 握手，就按本项目的恢复策略重启隧道。
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(240);

/// 告警阈值。超过正常最大间隔（约 135 秒）后，在换密钥仍有机会成功的阶段提前留下记录，
/// 用于定位中断根因。同一次异常只记一次。
pub const HANDSHAKE_WARN: Duration = Duration::from_secs(150);

/// 一次检查读到的 peer 状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// 距最后一次握手的时间；`None` 表示从未握手成功。
    pub since_handshake: Option<Duration>,
    /// 网关地址（外层 UDP/TCP 端点）。
    pub endpoint: Option<SocketAddr>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// 记住最后一次握手的时刻。boringtun 在会话被清除后（换密钥失败 90 秒，或 540 秒内
/// 没有新密钥）不再报告握手时间；不记住的话，间隔会被误算为“从未握手”。
#[derive(Default)]
pub struct LastHandshake(Option<Instant>);

impl LastHandshake {
    /// 用本次读到的“距上次握手时长”更新记录，返回据记录算出的间隔。
    pub fn update(&mut self, now: Instant, since: Option<Duration>) -> Option<Duration> {
        if let Some(at) = since.and_then(|d| now.checked_sub(d)) {
            self.0 = Some(self.0.map_or(at, |old| old.max(at)));
        }
        self.0.map(|at| now.duration_since(at))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// 间隔首次超过告警阈值。
    Warn(Duration),
    /// 告警之后重新完成了握手。
    Recovered(Duration),
    /// 超过超时阈值，应当退出。
    Timeout(Duration),
}

/// 判定逻辑，与计时器分离以便测试。
pub struct Monitor {
    started: Instant,
    warned: bool,
}

impl Monitor {
    pub fn new(started: Instant) -> Self {
        Monitor { started, warned: false }
    }

    /// 握手间隔。从未握手时从开始检查的时刻起算，隧道始终起不来也会触发恢复。
    pub fn gap(&self, now: Instant, s: &Sample) -> Duration {
        s.since_handshake.unwrap_or_else(|| now.duration_since(self.started))
    }

    pub fn check(&mut self, now: Instant, s: &Sample) -> Option<Event> {
        let gap = self.gap(now, s);
        if gap >= HANDSHAKE_TIMEOUT {
            return Some(Event::Timeout(gap));
        }
        if gap > HANDSHAKE_WARN {
            if !self.warned {
                self.warned = true;
                return Some(Event::Warn(gap));
            }
        } else if self.warned {
            self.warned = false;
            return Some(Event::Recovered(gap));
        }
        None
    }
}

fn wall_clock(gap: Duration) -> String {
    let at = SystemTime::now().checked_sub(gap).unwrap_or(SystemTime::UNIX_EPOCH);
    chrono::DateTime::<chrono::Utc>::from(at).format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn describe(s: &Sample, gap: Duration) -> String {
    let endpoint = s.endpoint.map_or_else(|| "未知".to_string(), |e| e.to_string());
    let last = match s.since_handshake {
        Some(_) => wall_clock(gap),
        None => format!("从未握手（自 {} 开始检查）", wall_clock(gap)),
    };
    format!(
        "网关 {endpoint}，最后握手 {last}，间隔 {}s，rx_bytes={} tx_bytes={}",
        gap.as_secs(),
        s.rx_bytes,
        s.tx_bytes
    )
}

pub fn message(event: &Event, s: &Sample) -> String {
    match event {
        Event::Warn(gap) => format!(
            "握手间隔超过 {}s 告警阈值：{}",
            HANDSHAKE_WARN.as_secs(),
            describe(s, *gap)
        ),
        Event::Recovered(gap) => format!("握手已恢复：{}", describe(s, *gap)),
        Event::Timeout(gap) => format!(
            "握手超时（阈值 {}s），退出并由 Docker 重启：{}",
            HANDSHAKE_TIMEOUT.as_secs(),
            describe(s, *gap)
        ),
    }
}

/// 每 `CHECK_INTERVAL` 读取一次 peer 状态，超时后返回最后一次读到的状态。
pub async fn watch<F, Fut>(endpoint: SocketAddr, mut sample: F) -> Sample
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Sample>,
{
    // 使用 tokio 时钟，测试可以在模拟时间下验证时限。
    let now = || tokio::time::Instant::now().into_std();
    let mut monitor = Monitor::new(now());
    let mut last = Sample { endpoint: Some(endpoint), ..Sample::default() };
    let mut sampled_at = now();
    let mut ticker = tokio::time::interval(CHECK_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 第一次 tick 立即返回；从下一个周期开始检查。
    ticker.tick().await;
    loop {
        // 读取设备统计也可能阻塞，不能让它绕过退出时限。保留上次诊断信息，
        // 以最后一次已知握手（或开始检查）+255s 为整个检查操作的最后期限。
        let base = last.since_handshake.and_then(|gap| sampled_at.checked_sub(gap)).unwrap_or(monitor.started);
        let deadline = tokio::time::Instant::from_std(base + HANDSHAKE_TIMEOUT + CHECK_INTERVAL);
        let read = async {
            ticker.tick().await;
            sample().await
        };
        let mut s = match tokio::time::timeout_at(deadline, read).await {
            Ok(s) => s,
            Err(_) => {
                if let Some(gap) = &mut last.since_handshake {
                    *gap += now().duration_since(sampled_at);
                }
                let gap = monitor.gap(now(), &last);
                log::error!("读取握手状态超出时限；{}", message(&Event::Timeout(gap), &last));
                return last;
            }
        };
        s.endpoint.get_or_insert(endpoint);
        sampled_at = now();
        last = s.clone();
        match monitor.check(now(), &s) {
            Some(e @ Event::Timeout(_)) => {
                log::error!("{}", message(&e, &s));
                return s;
            }
            Some(e @ Event::Warn(_)) => log::warn!("{}", message(&e, &s)),
            Some(e @ Event::Recovered(_)) => log::info!("{}", message(&e, &s)),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(since: Option<u64>) -> Sample {
        Sample {
            since_handshake: since.map(Duration::from_secs),
            endpoint: Some("203.0.113.7:7245".parse().unwrap()),
            rx_bytes: 1234,
            tx_bytes: 5678,
        }
    }

    #[test]
    fn thresholds_are_independent_and_ordered() {
        assert_eq!(CHECK_INTERVAL.as_secs(), 15);
        assert_eq!(HANDSHAKE_TIMEOUT.as_secs(), 240);
        assert_eq!(HANDSHAKE_WARN.as_secs(), 150);
        assert!(HANDSHAKE_WARN < HANDSHAKE_TIMEOUT);
        assert_eq!((HANDSHAKE_TIMEOUT + CHECK_INTERVAL).as_secs(), 255);
    }

    #[test]
    fn never_connected_counts_from_start() {
        let t0 = Instant::now();
        let mut m = Monitor::new(t0);
        assert_eq!(m.check(t0 + Duration::from_secs(150), &sample(None)), None);
        assert_eq!(m.check(t0 + Duration::from_secs(151), &sample(None)), Some(Event::Warn(Duration::from_secs(151))));
        assert_eq!(m.check(t0 + Duration::from_secs(240), &sample(None)), Some(Event::Timeout(Duration::from_secs(240))));
        assert_eq!(m.check(t0 + Duration::from_secs(241), &sample(None)), Some(Event::Timeout(Duration::from_secs(241))));
    }

    #[test]
    fn remembers_handshake_after_session_is_cleared() {
        let t0 = Instant::now();
        let mut last = LastHandshake::default();
        assert_eq!(last.update(t0, None), None);
        assert_eq!(last.update(t0 + Duration::from_secs(100), Some(Duration::from_secs(30))), Some(Duration::from_secs(30)));
        // 会话被清除：仍按记住的时刻计算。
        assert_eq!(last.update(t0 + Duration::from_secs(300), None), Some(Duration::from_secs(230)));
        // 新的握手覆盖旧记录。
        assert_eq!(last.update(t0 + Duration::from_secs(310), Some(Duration::from_secs(1))), Some(Duration::from_secs(1)));
    }

    #[test]
    fn session_clear_after_handshake_still_warns_and_times_out() {
        let t0 = Instant::now();
        let mut m = Monitor::new(t0);
        let mut last = LastHandshake::default();
        // 握手发生在 t0+100；t0+110 检查时读到“10 秒前握手”。
        let gap = last.update(t0 + Duration::from_secs(110), Some(Duration::from_secs(10))).unwrap();
        assert_eq!(gap, Duration::from_secs(10));
        assert_eq!(m.check(t0 + Duration::from_secs(110), &sample(Some(10))), None);

        // boringtun 清除会话后不再报告握手时间，必须继续按记住的时刻计算。
        let now = t0 + Duration::from_secs(251);
        let gap = last.update(now, None).unwrap();
        assert_eq!(gap, Duration::from_secs(151));
        let cleared = Sample { since_handshake: Some(gap), ..sample(None) };
        assert_eq!(m.check(now, &cleared), Some(Event::Warn(gap)));

        let now = t0 + Duration::from_secs(340);
        let gap = last.update(now, None).unwrap();
        assert_eq!(gap, Duration::from_secs(240));
        let cleared = Sample { since_handshake: Some(gap), ..sample(None) };
        assert_eq!(m.check(now, &cleared), Some(Event::Timeout(gap)));
    }

    #[test]
    fn warns_once_per_episode() {
        let t0 = Instant::now();
        let mut m = Monitor::new(t0);
        let events: Vec<_> = [120, 151, 166, 181, 10, 25, 160, 175]
            .into_iter()
            .filter_map(|gap| m.check(t0, &sample(Some(gap))))
            .collect();
        assert_eq!(
            events,
            vec![
                Event::Warn(Duration::from_secs(151)),
                Event::Recovered(Duration::from_secs(10)),
                Event::Warn(Duration::from_secs(160)),
            ]
        );
    }

    #[test]
    fn messages_carry_diagnostics_and_correct_threshold() {
        let s = sample(Some(250));
        let text = message(&Event::Timeout(Duration::from_secs(250)), &s);
        for needle in ["阈值 240s", "203.0.113.7:7245", "间隔 250s", "rx_bytes=1234", "tx_bytes=5678"] {
            assert!(text.contains(needle), "{needle} missing in {text}");
        }
        assert!(!text.contains("15s"), "退出日志不应引用检查周期：{text}");
        let never = message(&Event::Timeout(Duration::from_secs(241)), &sample(None));
        assert!(never.contains("从未握手"), "{never}");
    }

    /// 模拟时钟下的端到端验收：最后一次握手后，最迟 255 秒内返回（R1）。
    #[tokio::test(start_paused = true)]
    async fn exits_within_255s_of_last_handshake() {
        for offset in [0u64, 1, 7, 14] {
            // 最后一次握手发生在开始检查后 offset 秒。
            let start = tokio::time::Instant::now();
            let last = start + Duration::from_secs(offset);
            let s = watch("203.0.113.7:7245".parse().unwrap(), move || {
                let now = tokio::time::Instant::now();
                let since = now.checked_duration_since(last).unwrap_or_default();
                async move { sample(Some(since.as_secs())) }
            })
            .await;
            let elapsed = tokio::time::Instant::now().duration_since(last);
            assert!(elapsed >= HANDSHAKE_TIMEOUT && elapsed <= Duration::from_secs(255), "offset {offset}: {elapsed:?}");
            assert!(s.since_handshake.unwrap() >= HANDSHAKE_TIMEOUT);
        }
    }

    /// 与生产中 `Tunnel::sample` 相同：设备任务清除会话后，监控仍按最后握手时刻计时。
    #[tokio::test(start_paused = true)]
    async fn cleared_session_still_exits_within_255s_of_last_handshake() {
        let start = tokio::time::Instant::now();
        let handshake_at = start + Duration::from_secs(100);
        // boringtun 在 30 秒后清除会话，不再报告握手时间。
        let cleared_at = handshake_at + Duration::from_secs(30);
        let mut last = LastHandshake::default();
        let endpoint = "203.0.113.7:7245".parse().unwrap();
        watch(endpoint, move || {
            let now = tokio::time::Instant::now();
            let reported = now.checked_duration_since(handshake_at).filter(|_| now < cleared_at);
            let gap = last.update(now.into_std(), reported);
            async move { Sample { since_handshake: gap, endpoint: Some(endpoint), ..Sample::default() } }
        })
        .await;
        let elapsed = tokio::time::Instant::now().duration_since(handshake_at);
        assert!(
            elapsed >= HANDSHAKE_TIMEOUT && elapsed <= Duration::from_secs(255),
            "会话清除后未按最后握手计时：{elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn never_connected_exits_within_255s_of_start() {
        let start = tokio::time::Instant::now();
        watch("203.0.113.7:7245".parse().unwrap(), || async { sample(None) }).await;
        let elapsed = tokio::time::Instant::now().duration_since(start);
        assert!(elapsed >= HANDSHAKE_TIMEOUT && elapsed <= Duration::from_secs(255), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_device_read_cannot_delay_exit() {
        let start = tokio::time::Instant::now();
        let endpoint = "203.0.113.7:7245".parse().unwrap();
        let s = watch(endpoint, std::future::pending).await;
        assert_eq!(start.elapsed(), Duration::from_secs(255));
        assert_eq!(s.endpoint, Some(endpoint));
    }
}
