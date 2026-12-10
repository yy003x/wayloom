use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub struct Controller {
    pub profile_path: PathBuf,
}

pub fn private_write(path: &Path, data: &[u8]) -> Result<()> {
    // 文件继承当前用户 LocalAppData 目录的 ACL，同目录替换避免留下半写配置。
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("缺少数据目录")?)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

impl Controller {
    fn profile_text(&self) -> Result<String> {
        Ok(fs::read_to_string(&self.profile_path)?
            .trim_start_matches('\u{feff}')
            .to_owned())
    }
    pub fn profile(&self) -> Result<Profile> {
        Ok(serde_json::from_str(&self.profile_text()?)?)
    }
    pub fn import_to(&self, request: &imports::ImportRequest, target: &Path) -> Result<()> {
        let candidate = self.imported_profile(request)?;
        private_write(target, &serde_json::to_vec_pretty(&candidate)?)
    }

    pub fn render_to(
        &self,
        target: &Path,
        secret: String,
        ipv6: bool,
        loopback: &str,
    ) -> Result<()> {
        let mut profile = self.profile()?;
        // 用户代理设置由桌面进程单独保存和释放。内核只负责转发。
        profile.system_proxy = false;
        let snapshot = Snapshot {
            profile,
            secret,
            passwords: Default::default(),
            password_revisions: Default::default(),
        };
        let root = target.parent().context("缺少运行目录")?;
        let mut cfg = snapshot.render_config(ipv6, Some(root))?;
        for outbound in cfg["outbounds"].as_array_mut().context("缺少出口")? {
            if let Some(host) = outbound["server"].as_str()
                && (host == "localhost"
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback()))
            {
                ensure!(!loopback.is_empty(), "未找到 Windows 回环网卡");
                outbound["bind_interface"] = loopback.into();
            }
        }
        if snapshot.profile.tun {
            cfg["inbounds"][1]["interface_name"] = "Wayloom".into();
        }
        private_write(target, &serde_json::to_vec(&cfg)?)
    }
}
