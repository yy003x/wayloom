from http.client import IncompleteRead
from pathlib import Path
import plistlib
import shutil
import ssl
import subprocess
import sys
from urllib.error import HTTPError, URLError
from urllib.parse import quote
from urllib.request import urlopen
import xml.etree.ElementTree as ET


SPARKLE = "{http://www.andymatuschak.org/xml-namespaces/sparkle}"


def download_signed_archive(enclosure, target, verify):
    with urlopen(enclosure.attrib["url"], timeout=60) as response, target.open("wb") as output:
        shutil.copyfileobj(response, output)
    if target.stat().st_size != int(enclosure.attrib["length"]):
        raise ValueError("更新包下载长度与签名清单不一致")
    subprocess.run([*verify, target, enclosure.attrib[SPARKLE + "edSignature"]], check=True)


def prepare_previous(stable, packages, build, feed, verify):
    try:
        response = urlopen(stable, timeout=30)
    except HTTPError as error:
        if error.code == 404:
            return  # 首次发布只有完整包。
        raise
    previous_feed = feed.parent / "previous-appcast.xml"
    with response:
        previous_feed.write_bytes(response.read())
    subprocess.run([*verify, previous_feed], check=True)
    item = ET.parse(previous_feed).find("./channel/item")
    if item is None:
        raise ValueError("已发布的更新清单缺少版本")
    previous = item.findtext(SPARKLE + "version")
    if tuple(map(int, previous.split("."))) >= tuple(map(int, build.split("."))):
        return
    version = item.findtext(SPARKLE + "shortVersionString")
    base = packages + "/" + quote(version, safe="") + "/"
    enclosure = item.find("enclosure")
    if enclosure is None or enclosure.get("url") not in (base + "wayloom-arm64.zip", base + "wayloom-arm64.dmg"):
        raise ValueError("前一构建的完整包地址无效")
    archive = feed.parent / ("previous" + Path(enclosure.attrib["url"]).suffix)
    download_signed_archive(enclosure, archive, verify)
    archive.rename(feed / archive.name)


def generate(sparkle, key, info, feed):
    stable = info["SUFeedURL"]
    packages = stable.removesuffix("/stable/appcast.xml")
    if packages == stable:
        raise ValueError("更新源缺少 stable/appcast.xml")
    build = info["CFBundleVersion"]
    base = packages + "/" + quote(info["CFBundleShortVersionString"], safe="") + "/"
    verify = [sparkle / "bin/sign_update", "--verify", "--ed-key-file", key]
    try:
        prepare_previous(stable, packages, build, feed, verify)
    except (URLError, ConnectionError, TimeoutError, IncompleteRead) as error:
        if isinstance(error, HTTPError) and error.code < 500 and error.code not in (404, 408, 429):
            raise
        if isinstance(getattr(error, "reason", None), ssl.SSLError):
            raise
        print(f"无法下载前一构建，将生成签名完整包：{error}", file=sys.stderr)
    subprocess.run([sparkle / "bin/generate_appcast", "--ed-key-file", key, "--versions", build,
                    "--maximum-versions", "1", "--maximum-deltas", "1", "--download-url-prefix", base, feed], check=True)
    subprocess.run([*verify, feed / "appcast.xml"], check=True)
    item = ET.parse(feed / "appcast.xml").find("./channel/item")
    if item is None or item.findtext(SPARKLE + "version") != build:
        raise ValueError("生成的更新清单与本次构建不一致")


if __name__ == "__main__":
    sparkle, key, plist, feed = map(Path, sys.argv[1:])
    generate(sparkle, key, plistlib.loads(plist.read_bytes()), feed)
