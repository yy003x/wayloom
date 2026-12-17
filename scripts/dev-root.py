import fcntl
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile


def prepare_root(root, boot):
    root.mkdir(mode=0o700, exist_ok=True)
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise PermissionError(f"{root} 必须归当前用户所有，并且只允许该用户写入")
        if stat.S_IMODE(info.st_mode) != 0o700:
            # 直接执行 cargo 可能先按当前 umask 创建 target 的父目录。
            os.fchmod(fd, 0o700)
        # 多个检出可能同时开始构建，每次开机只清理一次项目自己的临时产物。
        fcntl.flock(fd, fcntl.LOCK_EX)
        marker = root / ".boot-session"
        previous = marker.read_text().strip() if marker.exists() else None
        if previous is not None and previous != boot:
            for name in ("build", "dist", "docker", "tmp"):
                path = root / name
                if path.is_symlink() or path.is_file():
                    path.unlink()
                elif path.is_dir():
                    shutil.rmtree(path)
        if previous != boot:
            with tempfile.NamedTemporaryFile(mode="w", dir=root, delete=False) as f:
                f.write(boot + "\n")
            os.replace(f.name, marker)
        return root
    finally:
        os.close(fd)


if __name__ == "__main__":
    if sys.platform == "darwin":
        boot = subprocess.check_output(["/usr/sbin/sysctl", "-n", "kern.bootsessionuuid"], text=True).strip()
    else:
        boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    print(prepare_root(Path(f"/tmp/wayloom-{os.getuid()}"), boot))
