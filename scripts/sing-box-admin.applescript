on run argv
    set commandText to "/usr/bin/lockf -k -t 30 /private/var/run/io.wayloom.install.lock"
    -- 卸载必须等到内核验收或回滚结束。安装时的旧服务迁移会自行申请 TUN 锁。
    if item 3 of argv is "uninstall" then
        set commandText to commandText & " /usr/bin/lockf -k -t 30 /private/var/run/io.wayloom.tun.lock"
    end if
    set commandText to commandText & " /bin/sh -c"
    repeat with arg in argv
        set commandText to commandText & " " & quoted form of (contents of arg)
    end repeat
    return do shell script commandText with administrator privileges without altering line endings
end run
