import functools
import http.server
import os
from pathlib import Path
import plistlib
import signal
import shutil
import subprocess
import tempfile
import threading
import time
import uuid
import xml.etree.ElementTree as ET


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def wait_for(check, directory, timeout=120):
    until = time.monotonic() + timeout
    while not check():
        if time.monotonic() > until:
            status = directory / "status"
            raise RuntimeError("等待更新超时：" + (status.read_text() if status.exists() else "未收到更新状态"))
        time.sleep(0.25)


def exercise(work, use_delta):
    sparkle = Path(run("bash", "scripts/package/sparkle.sh"))
    feed = work / "feed"
    feed.mkdir()
    allow_download = threading.Event()
    package_requests = []
    active = threading.Event()

    class FeedHandler(http.server.SimpleHTTPRequestHandler):
        def do_GET(self):
            if active.is_set() and self.path.endswith((".zip", ".delta")):
                package_requests.append(self.path)
                if not use_delta and len(package_requests) <= 3:
                    # 实际中断已传输部分数据的 HTTP 响应，让 URLSession 和 Sparkle 报告网络错误。
                    self.send_response(200)
                    self.send_header("Content-Length", str((feed / self.path.lstrip("/")).stat().st_size))
                    self.end_headers()
                    self.wfile.write(b"x" * 4096)
                    self.wfile.flush()
                    self.close_connection = True
                    return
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
    private.touch(mode=0o600)
    public = run(binary, "--generate-test-key", private)
    info = plistlib.loads(Path("packaging/macos/info.plist").read_bytes())
    # 从当前发行构建升级到隔离测试包的下一构建，测试包只由本机临时密钥签署。
    previous_version, previous_build = info["CFBundleShortVersionString"], info["CFBundleVersion"]
    version, build = previous_version + ".1", str(int(previous_build) + 1)
    info.update(CFBundleIdentifier="io.localproxy.update-test." + uuid.uuid4().hex, CFBundleExecutable="UpdateTest",
                CFBundleName="Wayloom Update Test", CFBundleShortVersionString=previous_version,
                CFBundleVersion=previous_build, SUPublicEDKey=public, SUFeedURL=url + "stable/appcast.xml")
    info["NSAppTransportSecurity"] = {"NSAllowsLocalNetworking": True}
    (c / "Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", app)
    stable = feed / "stable"
    stable.mkdir()

    def package(bundle, directory):
        directory.mkdir()
        run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", "--noqtn", bundle, directory / "wayloom-arm64.zip")
        run("python3", "scripts/package/update_feed.py", sparkle, private, bundle / "Contents/Info.plist", directory)
        shutil.copyfile(directory / "appcast.xml", stable / "appcast.xml")

    if use_delta:
        package(app, feed / previous_version)
    payload = work / "payload"
    payload.mkdir()
    candidate = payload / app.name
    run("ditto", app, candidate)
    info.update(CFBundleShortVersionString=version, CFBundleVersion=build)
    (candidate / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", candidate)
    package(candidate, feed / version)
    ns = "{http://www.andymatuschak.org/xml-namespaces/sparkle}"
    delta = ET.parse(stable / "appcast.xml").find(f"./channel/item/{ns}deltas/enclosure")
    if use_delta:
        assert delta is not None and delta.attrib[ns + "deltaFrom"] == previous_build
    else:
        assert delta is None
    active.set()
    hold = work / "editing"
    hold.touch()
    try:
        run("open", "-gn", app)
        status = work / "status"
        check = work / "check"
        if not use_delta:
            for attempt in (1, 2):
                wait_for(lambda: status.exists() and f"10 秒后重试（{attempt}/2）" in status.read_text(), work)
            wait_for(lambda: "自动重试两次后仍未完成下载" in status.read_text(), work)
            assert len(package_requests) == 3
            check.touch()
            wait_for(lambda: not check.exists(), work)
        wait_for(lambda: status.exists() and "正在后台下载" in status.read_text() and "已用" in status.read_text(), work)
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
        expected = "/" + delta.attrib["url"].removeprefix(url) if use_delta else f"/{version}/wayloom-arm64.zip"
        assert package_requests == [expected] * (1 if use_delta else 4), package_requests

        def up_to_date():
            return status.exists() and status.read_text() == "当前已是最新版本"

        wait_for(up_to_date, work)
        status.unlink()
        start = time.monotonic()
        check.touch()
        wait_for(lambda: not check.exists() and up_to_date(), work)
        print(f"手动检查立即返回进行中状态，测试端在 {time.monotonic() - start:.2f} 秒后收到最新版本通知。")
        mode = "签名增量包" if use_delta else "完整包两次自动重试后手动恢复"
        print(f"{mode}：Sparkle 已从 {previous_version}（{previous_build}）自动安装并重启至 {version}（{build}）。")
    finally:
        allow_download.set()
        server.shutdown()
        for receipt in work.glob("pid-*"):
            pid = int(receipt.read_text())
            if str(app) in subprocess.run(["ps", "-p", str(pid), "-o", "command="], text=True, capture_output=True).stdout:
                os.kill(pid, signal.SIGTERM)


if __name__ == "__main__":
    # 临时工作目录仅当前用户可读，包内权限与正式发行使用的权限一致。
    os.umask(0o022)
    for use_delta in (False, True):
        with tempfile.TemporaryDirectory(prefix="update-install-", dir=os.environ["TMPDIR"]) as tmp:
            exercise(Path(tmp), use_delta)
