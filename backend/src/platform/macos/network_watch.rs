use anyhow::{Result, ensure};
use std::{
    ffi::CStr,
    io,
    os::fd::RawFd,
    thread,
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn notify_register_file_descriptor(
        name: *const libc::c_char,
        fd: *mut RawFd,
        flags: libc::c_int,
        token: *mut libc::c_int,
    ) -> u32;
    fn notify_cancel(token: libc::c_int) -> u32;
}

struct Notifications {
    fd: RawFd,
    token: libc::c_int,
}

impl Drop for Notifications {
    fn drop(&mut self) {
        // libnotify 在注销最后一个 token 时同时关闭该描述符。
        unsafe { notify_cancel(self.token) };
    }
}

impl Notifications {
    fn subscribe(name: &CStr) -> Result<Self> {
        let (mut fd, mut token) = (-1, -1);
        let rc = unsafe { notify_register_file_descriptor(name.as_ptr(), &mut fd, 0, &mut token) };
        ensure!(rc == 0, "注册 macOS 网络变更通知失败（{rc}）");
        let subscription = Self { fd, token };
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(subscription)
    }

    fn receive_until(&self, deadline: Instant) -> Result<bool> {
        let mut poll = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = left.as_millis().min(i32::MAX as u128) as i32;
            let rc = unsafe { libc::poll(&mut poll, 1, timeout) };
            if rc == 0 {
                return Ok(false);
            }
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.into());
            }
            ensure!(poll.revents == libc::POLLIN, "macOS 网络通知描述符已断开");
            let mut token = [0u8; 4];
            let n = unsafe { libc::read(self.fd, token.as_mut_ptr().cast(), token.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.into());
            }
            ensure!(n as usize == token.len(), "macOS 网络通知不完整");
            return Ok(true);
        }
    }

    fn wait(&self, timeout: Duration) -> Result<bool> {
        let notified = self.receive_until(Instant::now() + timeout)?;
        if notified {
            // 在固定窗口合并拔线、DHCP 和默认路由通知；持续有事件也不能推迟检查。
            let end = Instant::now() + Duration::from_millis(150);
            while Instant::now() < end && self.receive_until(end)? {}
        }
        Ok(notified)
    }
}

pub(super) fn watch(mut check: impl FnMut() -> Result<bool>) {
    let mut events = None;
    let first_retry = Duration::from_millis(500);
    let mut retry = first_retry;
    loop {
        if events.is_none() {
            events = Notifications::subscribe(c"com.apple.system.config.network_change")
                .map_err(|e| eprintln!("{e:#}"))
                .ok();
        }
        let wait = match check() {
            Ok(false) => {
                retry = first_retry;
                Duration::from_secs(60)
            }
            other => {
                if let Err(e) = other {
                    eprintln!("按网络变化更新 TUN 失败：{e:#}");
                }
                let delay = retry;
                retry = (retry * 2).min(Duration::from_secs(15));
                delay
            }
        };
        match &events {
            Some(subscription) => match subscription.wait(wait) {
                Ok(true) => retry = first_retry,
                Ok(false) => {}
                Err(e) => {
                    eprintln!("读取 macOS 网络变更通知失败：{e:#}");
                    events = None;
                    thread::sleep(Duration::from_secs(1));
                }
            },
            None => thread::sleep(wait.min(Duration::from_secs(1))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::CString, process::Command};

    #[test]
    fn darwin_notification_wakes_a_waiter_and_coalesces_a_burst() -> Result<()> {
        let name = CString::new(format!("io.localproxy.test.handoff.{}", std::process::id()))?;
        let sub = Notifications::subscribe(&name)?;
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            let name = name.to_str().unwrap();
            Command::new("/usr/bin/notifyutil")
                .args(["-p", name, "-p", name])
                .status()
        });
        let start = Instant::now();
        let notified = sub.wait(Duration::from_secs(3))?;
        ensure!(
            sender.join().unwrap()?.success() && notified,
            "未收到 Darwin 事件"
        );
        let elapsed = start.elapsed();
        ensure!(elapsed < Duration::from_secs(2), "等待通知耗时 {elapsed:?}");
        assert!(!sub.wait(Duration::from_millis(15))?);
        eprintln!("macOS 事件到合并完成（含 40 ms 发送延迟）：{elapsed:?}");
        Ok(())
    }
}
