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
    allow_download = threading.Event()
    package_requests = []

    class FeedHandler(http.server.SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/wayloom-arm64.zip":
                package_requests.append(self.path)
                if not allow_download.wait(120):
                    self.send_error(503)
                    return
            super().do_GET()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(FeedHandler, directory=feed))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/"
    app = work / "UpdateTest.app"
    c = app / "Contents"
    (c / "MacOS").mkdir(parents=True)
    (c / "Frameworks").mkdir()
    binary = c / "MacOS/UpdateTest"
    run("ditto", sparkle / "Sparkle.framework", c / "Frameworks/Sparkle.framework")
    run("xcrun", "--sdk", "macosx", "swiftc", "-F", sparkle, "-framework", "Sparkle", "-Xlinker", "-rpath",
        "-Xlinker", "@executable_path/../Frameworks", "apps/macos/updates/updatechecker.swift", "apps/macos/updates/bridge.swift", "tests/update_host.swift", "-o", binary)
    private = work / "test.key"
    public = run(binary, "--generate-test-key", private)
    info = plistlib.loads(Path("packaging/macos/info.plist").read_bytes())
    # 从当前发行构建升级到隔离测试包的下一构建，测试包只由本机临时密钥签署。
    previous_version, previous_build = info["CFBundleShortVersionString"], info["CFBundleVersion"]
    version, build = previous_version, str(int(previous_build) + 1)
    info.update(CFBundleIdentifier="io.localproxy.update-test." + uuid.uuid4().hex, CFBundleExecutable="UpdateTest",
                CFBundleName="Wayloom Update Test", CFBundleShortVersionString=previous_version,
                CFBundleVersion=previous_build, SUPublicEDKey=public, SUFeedURL=url + "appcast.xml")
    info["NSAppTransportSecurity"] = {"NSAllowsLocalNetworking": True}
    (c / "Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", app)
    payload = work / "payload"
    payload.mkdir()
    candidate = payload / app.name
    run("ditto", app, candidate)
    info.update(CFBundleShortVersionString=version, CFBundleVersion=build)
    (candidate / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", candidate)
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", "--noqtn", candidate, feed / "wayloom-arm64.zip")
    run(sparkle / "bin/generate_appcast", "--ed-key-file", private, "--maximum-deltas", "0", "--download-url-prefix", url, feed)
    run(sparkle / "bin/sign_update", "--verify", "--ed-key-file", private, feed / "appcast.xml")
    hold = work / "editing"
    hold.touch()
    try:
        run("open", "-gn", app)
        status = work / "status"
        check = work / "check"
        wait_for(lambda: package_requests and status.exists() and "正在下载" in status.read_text(), work)
        check.write_text("downloading")
        wait_for(lambda: not check.exists(), work)
        allow_download.set()
        wait_for(lambda: (work / "status").exists() and "完成当前编辑" in (work / "status").read_text(), work)
        previous_pid, new_pid = work / f"pid-{previous_build}", work / f"pid-{build}"
        assert previous_pid.is_file() and not new_pid.exists()
        hold.unlink()
        wait_for(new_pid.is_file, work)
        assert previous_pid.read_text() != new_pid.read_text()
        installed = plistlib.loads((c / "Info.plist").read_bytes())
        assert (installed["CFBundleShortVersionString"], installed["CFBundleVersion"]) == (version, build)
        run("codesign", "--verify", "--strict", "--deep", app)
        assert len(package_requests) == 1, "重复点击检查不应再次下载安装包"

        def up_to_date():
            return status.exists() and status.read_text() == "当前已是最新版本"

        wait_for(up_to_date, work)
        status.unlink()
        start = time.monotonic()
        check.touch()
        wait_for(lambda: not check.exists() and up_to_date(), work)
        print(f"手动检查立即返回进行中状态，测试端在 {time.monotonic() - start:.2f} 秒后收到最新版本通知。")
        print(f"Sparkle 测试应用已从 {previous_version}（{previous_build}）自动安装并重启至 {version}（{build}）。")
    finally:
        allow_download.set()
        server.shutdown()
        for receipt in work.glob("pid-*"):
            pid = int(receipt.read_text())
            if str(app) in subprocess.run(["ps", "-p", str(pid), "-o", "command="], text=True, capture_output=True).stdout:
                os.kill(pid, signal.SIGTERM)


if __name__ == "__main__":
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="update-install-", dir=os.environ["TMPDIR"]) as tmp:
        exercise(Path(tmp))
