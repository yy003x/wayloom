import fcntl
import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.parse import quote, urlsplit
from urllib.request import Request, urlopen
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[2]
SPARKLE = "http://www.andymatuschak.org/xml-namespaces/sparkle"


def sync(key):
    info = plistlib.loads((ROOT / "packaging/macos/info.plist").read_bytes())
    stable = info["SUFeedURL"]
    packages = stable.removesuffix("/stable/appcast.xml")
    origin = urlsplit(packages)
    if packages == stable or origin.netloc != "gitlab.xiaoluxue.cn" or origin.scheme != "https":
        raise ValueError("更新源必须使用项目 GitLab 的 HTTPS 软件包地址")
    project = packages.split("/packages/generic/")[0]
    token_file = Path(os.environ.get("WAYLOOM_GITLAB_TOKEN_FILE", "~/.wayloom/release/gitlab-token")).expanduser()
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
    links = {entry["url"]: entry for entry in release["assets"]["links"]}
    dmg, feed = base + "wayloom-arm64.dmg", base + "appcast.xml"
    if dmg not in links or feed not in links:
        raise ValueError("最新 GitLab Release 缺少指向对应版本软件包的 DMG 或 appcast.xml 附件")

    scratch = Path.home() / ".wayloom/tmp"
    scratch.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        path = Path(directory) / "appcast.xml"
        with urlopen(feed, timeout=30) as response:
            path.write_bytes(response.read())
        sparkle = subprocess.check_output(["bash", "scripts/dev-env.sh", "bash", "scripts/package/sparkle.sh"],
                                          cwd=ROOT, text=True).strip()
        signer = [str(Path(sparkle) / "bin/sign_update"), "--ed-key-file", str(key)]
        subprocess.run([*signer, "--verify", path], check=True)
        tree = ET.parse(path)
        item = tree.find("./channel/item")
        if item is None or item.findtext(f"{{{SPARKLE}}}shortVersionString") != version:
            raise ValueError("签名清单的版本与最新 GitLab Release 不一致")
        enclosure = item.find("enclosure")
        if enclosure is None or not enclosure.get("url") or enclosure.get("url") not in (dmg, links[dmg].get("direct_asset_url")):
            raise ValueError("签名清单与 Release 的 DMG 附件不匹配")
        with urlopen(Request(dmg, method="HEAD"), timeout=30) as response:
            if int(response.headers["Content-Length"]) != int(enclosure.attrib["length"]):
                raise ValueError("匿名下载的 DMG 长度与签名清单不一致")
        if enclosure.get("url") != dmg:
            # 早期清单使用需要登录的 Release 跳转地址。保留 DMG 签名，只重新签署公开清单。
            ET.register_namespace("sparkle", SPARKLE)
            enclosure.set("url", dmg)
            tree.write(path, encoding="utf-8", xml_declaration=True)
            subprocess.run([*signer, path], check=True)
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
        gitlab(stable, "--upload-file", str(path), expected=201)
        print(f"已将 {release['tag_name']} 的签名清单发布到 {stable}")


if __name__ == "__main__":
    key = Path(os.environ.get("WAYLOOM_UPDATE_KEY_FILE", "~/.wayloom/release/sparkle/ed25519.key")).expanduser()
    # 同一签名机同时处理两个发布时，按顺序读取最新 Release 并更新固定清单。
    with key.open("rb") as signing_key:
        fcntl.flock(signing_key, fcntl.LOCK_EX)
        sync(key)
