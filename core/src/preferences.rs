use crate::{Controller, private_write};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

fn with_values<T>(path: &Path, f: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
    let parent = path.parent().context("缺少偏好目录")?;
    fs::create_dir_all(parent)?;
    // macOS 原面板以目录 flock 保护同一份偏好文件。
    #[cfg(not(windows))]
    let lock = fs::File::open(parent)?;
    #[cfg(windows)]
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join("preferences.lock"))?;
    lock.lock()?;
    let mut values: Value = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.into()),
    };
    ensure!(values.is_object(), "偏好文件格式错误");
    let before = values.clone();
    let out = f(&mut values)?;
    if values != before {
        private_write(path, &serde_json::to_vec_pretty(&values)?)?;
    }
    Ok(out)
}

impl Controller {
    pub(crate) fn desktop_preferences(&self, action: &str, request: &Value) -> Result<Value> {
        let directory = self.profile_location().parent().context("缺少配置目录")?;
        let preferences = with_values(&directory.join("preferences.json"), |v| {
            if let Some(flag) = request["daily"].as_bool() {
                v["subscriptionDailyRefresh"] = flag.into();
            }
            for key in ["checkRules", "autoRules"] {
                if let Some(flag) = request[key].as_bool() {
                    v[key] = flag.into();
                }
            }
            if let Some(theme) = request["theme"].as_str() {
                ensure!(matches!(theme, "system" | "light" | "dark"), "未知外观");
                v["theme"] = theme.into();
            }
            Ok(
                json!({"daily":v["subscriptionDailyRefresh"].as_bool().unwrap_or(false),"theme":v["theme"].as_str().unwrap_or("system"),
                    "checkRules":v["checkRules"].as_bool().unwrap_or(false),"autoRules":v["autoRules"].as_bool().unwrap_or(false)}),
            )
        })?;
        if action == "preferences" {
            return Ok(preferences);
        }
        if preferences["daily"] != true {
            return Ok(Value::Null);
        }
        let status = self.subscription_status()?;
        let Some(id) = status["id"].as_str() else {
            return Ok(Value::Null);
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        if now.saturating_sub(status["updated"].as_u64().context("订阅时间无效")?) < 86400 {
            return Ok(Value::Null);
        }
        let run = directory.parent().context("缺少用户数据目录")?.join("run");
        with_values(&run.join("panel-state.json"), |v| {
            let key = format!("subscriptionAttempt.{id}");
            if now.saturating_sub(v[&key].as_f64().unwrap_or(0.) as u64) <= 3600 {
                return Ok(Value::Null);
            }
            v[key] = now.into();
            Ok(json!(id))
        })
    }
}
