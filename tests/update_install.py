import functools
import http.server
import os
from pathlib import Path
import plistlib
import signal
import subprocess
import tempfile
import threading
import time
import uuid


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def wait_for(check, directory, timeout=120):
    until = time.monotonic() + timeout
    while not check():
        if time.monotonic() > until:
            status = directory / "status"
            raise RuntimeError("等待更新超时：" + (status.read_text() if status.exists() else "未收到更新状态"))
        time.sleep(0.25)


def exercise(work):
    sparkle = Path(run("bash", "scripts/package/sparkle.sh"))
    feed = work / "feed"
    feed.mkdir()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(http.server.SimpleHTTPRequestHandler, directory=feed))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/"
    app = work / "UpdateTest.app"
    c = app / "Contents"
    (c / "MacOS").mkdir(parents=True)
    (c / "Frameworks").mkdir()
    binary = c / "MacOS/UpdateTest"
    run("ditto", sparkle / "Sparkle.framework", c / "Frameworks/Sparkle.framework")
    run("xcrun", "--sdk", "macosx", "swiftc", "-F", sparkle, "-framework", "Sparkle", "-Xlinker", "-rpath",
        "-Xlinker", "@executable_path/../Frameworks", "apps/macos/app/updates.swift", "tests/update_host.swift", "-o", binary)
    private = work / "test.key"
    public = run(binary, "--generate-test-key", private)
    info = plistlib.loads(Path("packaging/macos/info.plist").read_bytes())
    info.update(CFBundleIdentifier="io.localproxy.update-test." + uuid.uuid4().hex, CFBundleExecutable="UpdateTest",
                CFBundleName="Wayloom Update Test", CFBundleVersion="29", SUPublicEDKey=public, SUFeedURL=url + "appcast.xml")
    info["NSAppTransportSecurity"] = {"NSAllowsLocalNetworking": True}
    (c / "Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", app)
    payload = work / "payload"
    payload.mkdir()
    candidate = payload / app.name
    run("ditto", app, candidate)
    info["CFBundleVersion"] = "30"
    (candidate / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", candidate)
    (payload / "Applications").symlink_to("/Applications")
    run("hdiutil", "create", "-quiet", "-format", "UDZO", "-srcfolder", payload, feed / "wayloom-arm64.dmg")
    run(sparkle / "bin/generate_appcast", "--ed-key-file", private, "--maximum-deltas", "0", "--download-url-prefix", url, feed)
    run(sparkle / "bin/sign_update", "--verify", "--ed-key-file", private, feed / "appcast.xml")
    hold = work / "editing"
    hold.touch()
    try:
        run("open", "-gn", app)
        wait_for(lambda: (work / "status").exists() and "完成当前编辑" in (work / "status").read_text(), work)
        assert (work / "pid-29").is_file() and not (work / "pid-30").exists()
        hold.unlink()
        wait_for(lambda: (work / "pid-30").is_file(), work)
        assert (work / "pid-29").read_text() != (work / "pid-30").read_text()
        assert plistlib.loads((c / "Info.plist").read_bytes())["CFBundleVersion"] == "30"
        run("codesign", "--verify", "--strict", "--deep", app)
        print("真实签名更新通过：后台下载 DMG，保留编辑中的构建 29，结束编辑后自动安装并重启至构建 30。")
    finally:
        server.shutdown()
        for receipt in work.glob("pid-*"):
            pid = int(receipt.read_text())
            if str(app) in subprocess.run(["ps", "-p", str(pid), "-o", "command="], text=True, capture_output=True).stdout:
                os.kill(pid, signal.SIGTERM)


if __name__ == "__main__":
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="update-install-", dir=os.environ["LOCAL_PROXY_WORK_DIR"]) as tmp:
        exercise(Path(tmp))
