use super::*;

const OLD_ROOT: &str = "/private/var/db/io.localproxy.manager";
const OLD_TUN: &str = "/private/var/db/io.localproxy.singbox-tun";
pub(in crate::platform) const JOURNAL: &str =
    "/private/var/db/io.wayloom.manager/legacy-migration.json";

fn legacy(request: Request<&Snapshot>) -> Result<String> {
    TunManager::Legacy.call(request)
}

fn old_program(plist: &Path) -> Result<PathBuf> {
    Ok(output(
        Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.0", "raw", "-o", "-"])
            .arg(plist),
    )?
    .into())
}

fn retire(manager: &Path, tun: Option<&Path>) -> Result<()> {
    // 归档已经验证归属的启动文件，保留旧运行副本，旧标签不会在下次开机被加载。
    let archive = Path::new(OLD_ROOT).join("retired-launchd");
    fs::create_dir_all(&archive)?;
    let mut moved = Vec::new();
    let result = (|| -> Result<()> {
        for plist in tun.into_iter().chain(Some(manager)) {
            let dst = archive.join(plist.file_name().context("无效的旧启动项")?);
            ensure!(!dst.try_exists()?, "旧服务备份已存在：{}", dst.display());
            fs::rename(plist, &dst)?;
            moved.push((plist, dst));
        }
        if job_loaded("system/io.localproxy.manager")? {
            output(
                Command::new("/bin/launchctl").args(["bootout", "system/io.localproxy.manager"]),
            )?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        for (src, dst) in moved.into_iter().rev() {
            fs::rename(dst, src)
                .with_context(|| format!("停用旧服务失败（{e:#}），恢复启动文件也失败"))?;
        }
        return Err(e);
    }
    Ok(())
}

pub fn migrate_legacy() -> Result<()> {
    ensure!(unsafe { libc::geteuid() } == 0, "迁移需要管理员授权");
    let manager = Path::new(LEGACY);
    if !manager.try_exists()? {
        return Ok(());
    }
    ensure!(
        old_program(manager)? == Path::new(OLD_ROOT).join("current/local-proxy"),
        "旧管理服务路径冲突"
    );
    let owner = fs::read_to_string(Path::new(ROOT).join("owner"))?;
    ensure!(
        fs::read_to_string(Path::new(OLD_ROOT).join("owner"))? == owner,
        "原 TUN 属于另一账户"
    );
    let uid: u32 = owner.trim().parse()?;
    ready()?;
    let tun_plist = Path::new(tun::LEGACY_PLIST);
    let journal = Path::new(JOURNAL);
    if journal.try_exists()? {
        // 安装器或机器上次在交接中退出。先恢复同一份旧配置，再重试。
        let state: NetworkState = serde_json::from_reader(File::open(journal)?)?;
        let archived = Path::new(OLD_ROOT)
            .join("retired-launchd")
            .join(tun_plist.file_name().unwrap());
        if !tun_plist.try_exists()? && archived.try_exists()? {
            fs::rename(archived, tun_plist)?;
        }
        restore(&state)?;
        fs::remove_file(journal)?;
    }
    if !tun_plist.try_exists()? {
        ensure!(!job_loaded(tun::LEGACY_JOB)?, "旧 TUN 正在切换，请稍后再试");
        ensure!(
            !Path::new(OLD_ROOT)
                .join("tun-system-proxy.json")
                .try_exists()?,
            "旧后台仍持有系统代理，请先完成释放"
        );
        return retire(manager, None);
    }
    ensure!(
        job_loaded(tun::LEGACY_JOB)?,
        "旧 TUN 处于暂停状态，请先恢复或停止后再迁移"
    );
    let program = old_program(tun_plist)?;
    let root = Path::new(OLD_TUN);
    ensure!(
        ["slot-a", "slot-b"]
            .iter()
            .any(|slot| root.join(slot).join("local-proxy") == program),
        "旧 TUN 运行路径冲突"
    );
    let snapshot: Snapshot =
        serde_json::from_reader(File::open(program.with_file_name("snapshot.json"))?)?;
    let state: Option<NetworkState> = serde_json::from_str(&legacy(Request::NetworkState)?)?;
    let state = state.context("无法确认旧 TUN 的网络状态")?;
    ensure!(state.tun && !tun::bundled_registered()?, "新旧 TUN 状态不允许交接");
    crate::private_write(journal, &serde_json::to_vec(&state)?)?;
    // 只有此处会短暂释放在用的 TUN。任何候选验收失败均通过旧协议恢复原有网络。
    let result = (|| -> Result<()> {
        legacy(Request::Suspend)?;
        Request::Start(&snapshot).call()?;
        Request::SetSystemProxy(state.proxy).call()?;
        let current = TunManager::Bundled.network_state()?.context("新服务未返回网络状态")?;
        ensure!(
            current.tun && current.proxy == state.proxy,
            "新服务未接管原来的网络状态"
        );
        ensure!(tun::current_build()?, "新 TUN 与安装的版本不符");
        let (interface, _) =
            release::running_tun_interface()?.context("未找到新 TUN 的公网接口")?;
        let gid = output(Command::new("/usr/bin/id").args(["-g", owner.trim()]))?.parse()?;
        check_tun_site(
            uid,
            gid,
            &interface,
            &snapshot.profile.tun_checks.public_url,
        )
        .context("新 TUN 的公网连通性未通过")?;
        retire(manager, Some(tun_plist))
    })();
    if let Err(err) = result {
        restore(&state).with_context(|| format!("新 TUN 迁移失败（{err:#}），恢复原网络失败"))?;
        fs::remove_file(journal)?;
        return Err(err.context("迁移失败，已恢复原 TUN 和系统代理"));
    }
    fs::remove_file(journal)?;
    Ok(())
}

fn restore(state: &NetworkState) -> Result<()> {
    if tun::bundled_registered()? {
        Request::Stop.call()?;
    }
    if !job_loaded(tun::LEGACY_JOB)? {
        legacy(Request::Resume)?;
    }
    legacy(Request::SetSystemProxy(state.proxy))?;
    let restored: Option<NetworkState> = serde_json::from_str(&legacy(Request::NetworkState)?)?;
    ensure!(
        restored.is_some_and(|s| s.tun && s.proxy == state.proxy),
        "原网络未恢复"
    );
    Ok(())
}
