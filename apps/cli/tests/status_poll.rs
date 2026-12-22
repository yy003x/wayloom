#![cfg(target_os = "macos")]

use anyhow::{Result, ensure};
use serde_json::Value;
use std::{fs, process::Command, sync::mpsc, thread, time::Duration};

#[test]
fn status_poll_skips_a_busy_controller_and_resumes_after_release() -> Result<()> {
    let home = tempfile::tempdir()?;
    let service = home.path().join(".wayloom/run/service");
    fs::create_dir_all(&service)?;
    let query = |action: &str| -> Result<Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_wayloom"))
            .env("HOME", home.path())
            .args(["desktop", action])
            .output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };

    let lock = fs::File::create(service.join("control.lock"))?;
    lock.lock()?;
    // 使用真实的跨进程锁。若轮询错误地阻塞，先释放锁再结束测试。
    let (send, receive) = mpsc::channel();
    let busy = thread::scope(|scope| {
        scope.spawn(|| {
            let _ = send.send(query("poll-status"));
        });
        let result = receive.recv_timeout(Duration::from_secs(3));
        drop(lock);
        result
    })??;
    assert!(busy.is_null());
    assert!(!service.join("token").exists());
    let resumed = query("poll-status")?;
    assert!(resumed["state"].is_string());
    assert_eq!(resumed["state"], query("status")?["state"]);

    fs::write(service.join("accepted-records.json"), "[broken")?;
    assert!(query("poll-status").is_err());
    Ok(())
}
