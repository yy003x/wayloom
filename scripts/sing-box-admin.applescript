on run argv
    set commandText to "/usr/bin/lockf -k -t 30 /private/var/run/io.localproxy.singbox-tun.lock /bin/sh -c"
    repeat with arg in argv
        set commandText to commandText & " " & quoted form of (contents of arg)
    end repeat
    return do shell script commandText with administrator privileges without altering line endings
end run
