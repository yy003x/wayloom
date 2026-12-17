import os
from pathlib import Path
import runpy
import stat
import subprocess
import sys
import tempfile


script = Path(__file__).resolve().parents[1] / "scripts/dev-root.py"
prepare_root = runpy.run_path(str(script))["prepare_root"]
user_root = Path(subprocess.check_output([sys.executable, script], text=True).strip())
assert user_root == Path(f"/tmp/wayloom-{os.getuid()}")
assert user_root.stat().st_uid == os.getuid()
assert stat.S_IMODE(user_root.stat().st_mode) == 0o700
with tempfile.TemporaryDirectory(dir=os.environ["TMPDIR"]) as work:
    root = prepare_root(Path(work) / "wayloom", "boot-1")
    archive = Path(work) / "release"
    archive.mkdir()
    (archive / "key").touch()
    for name in ("build", "dist", "docker", "tmp"):
        (root / name).mkdir()
    (root / "build/archive").symlink_to(archive, target_is_directory=True)
    prepare_root(root, "boot-1")
    assert (root / "build/archive/key").exists()
    prepare_root(root, "boot-2")
    assert {p.name for p in root.iterdir()} == {".boot-session"}
    assert (archive / "key").exists()
