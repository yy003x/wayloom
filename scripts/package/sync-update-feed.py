import fcntl
import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.parse import quote, unquote, urlsplit
from urllib.request import Request, urlopen
import xml.etree.ElementTree as ET

from update_feed import download_signed_archive


ROOT = Path(__file__).resolve().parents[2]
SPARKLE = "http://www.andymatuschak.org/xml-namespaces/sparkle"


def sync(key, token_file):
    info = plistlib.loads((ROOT / "packaging/macos/info.plist").read_bytes())
    stable = info["SUFeedURL"]
    packages = stable.removesuffix("/stable/appcast.xml")
    origin = urlsplit(packages)
    if packages == stable or origin.netloc != "gitlab.xiaoluxue.cn" or origin.scheme != "https":
        raise ValueError("更新源必须使用项目 GitLab 的 HTTPS 软件包地址")
    project = packages.split("/packages/generic/")[0]
    token = token_file.read_text().strip()
    if not token or len(token.splitlines()) != 1:
        raise ValueError("GitLab 发布令牌文件无效")

    def gitlab(url, *options, expected=200):
        # 发布凭据通过标准输入交给 curl，客户端只访问匿名下载地址。
        result = subprocess.run(
            ["curl", "-qfsS", "--proto", "=https", "--proto-redir", "=https", "--max-time", "60",
             "--header", "@-", "--write-out", "\n%{http_code}", *options, url],
            input=f"Authorization: Bearer {token}\n".encode(), stdout=subprocess.PIPE, check=True,
        ).stdout
        body, _, status = result.rpartition(b"\n")
        if int(status) != expected:
            raise ValueError(f"GitLab 返回 HTTP {status.decode()}，预期为 {expected}")
        return body

    release = json.loads(gitlab(project + "/releases/permalink/latest", "--location"))
    version = release["tag_name"].removeprefix("v")
    base = packages + "/" + quote(version, safe="") + "/"
    feed = base + "appcast.xml"
    installer = base + "wayloom-arm64.zip"
    if installer not in {entry["url"] for entry in release["assets"]["links"]}:
        raise ValueError("最新 GitLab Release 缺少对应版本的 macOS ZIP")

    dev_root = subprocess.check_output(["python3", ROOT / "scripts/dev-root.py"], text=True).strip()
    scratch = Path(dev_root) / "tmp"
    scratch.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        path = Path(directory) / "appcast.xml"
        with urlopen(feed, timeout=30) as response:
            path.write_bytes(response.read())
        sparkle = subprocess.check_output(["bash", "scripts/dev-env.sh", "bash", "scripts/package/sparkle.sh"],
                                          cwd=ROOT, text=True).strip()
        signer = [str(Path(sparkle) / "bin/sign_update"), "--ed-key-file", str(key)]
        subprocess.run([*signer, "--verify", path], check=True)
        item = ET.parse(path).find("./channel/item")
        if item is None or item.findtext(f"{{{SPARKLE}}}shortVersionString") != version:
            raise ValueError("签名清单的版本与最新 GitLab Release 不一致")
        enclosure = item.find("enclosure")
        archive = enclosure.get("url") if enclosure is not None else None
        if archive not in (installer, base + "wayloom-arm64.dmg"):
            raise ValueError("更新包必须使用当前版本软件包库的匿名下载地址")
        with urlopen(Request(archive, method="HEAD"), timeout=30) as response:
            if int(response.headers["Content-Length"]) != int(enclosure.attrib["length"]):
                raise ValueError("匿名下载的 macOS 安装包长度与签名清单不一致")
        for delta in item.findall(f"{{{SPARKLE}}}deltas/enclosure"):
            url = delta.attrib["url"]
            name = unquote(url.removeprefix(base))
            if "/" in name or not name.endswith(".delta") or url != base + quote(name, safe=""):
                raise ValueError("增量包必须使用当前版本软件包库的匿名下载地址")
            download_signed_archive(delta, Path(directory) / name, [*signer, "--verify"])
        try:
            with urlopen(stable, timeout=30) as response:
                current = response.read()
            if current == path.read_bytes():
                print(f"匿名更新源已指向 {release['tag_name']}")
                return
            previous = ET.fromstring(current).findtext(f"./channel/item/{{{SPARKLE}}}version")
            candidate = item.findtext(f"{{{SPARKLE}}}version")
            if tuple(map(int, previous.split("."))) >= tuple(map(int, candidate.split("."))):
                raise ValueError("新清单的构建号必须高于已发布的构建号")
        except HTTPError as error:
            if error.code != 404:
                raise
        if archive != installer:
            raise ValueError("发布新的更新清单时，更新包必须与 Release 的 macOS ZIP 一致")
        gitlab(stable, "--upload-file", str(path), expected=201)
        print(f"已将 {release['tag_name']} 的签名清单发布到 {stable}")


if __name__ == "__main__":
    release_dir = Path(os.environ.get("WAYLOOM_RELEASE_DIR") or Path.home() / ".wayloom/release")
    key = release_dir / "ed25519.key"
    # 同一签名机同时处理两个发布时，按顺序读取最新 Release 并更新固定清单。
    with key.open("rb") as signing_key:
        fcntl.flock(signing_key, fcntl.LOCK_EX)
        sync(key, release_dir / "gitlab-token")
