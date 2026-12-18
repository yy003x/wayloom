import json
from pathlib import Path
import subprocess
import sys
import tempfile
import zlib


def build_index(source, destination):
    files = {
        "geoip-builtin-cn": source / "geoip-cn.srs",
        "geoip-builtin-overseas": source / "geoip-overseas.srs",
        "geosite-builtin-cn": source / "geosite-cn.srs",
        **{"geosite-preset-" + path.stem.removeprefix("geosite-").replace("-non-cn", "-!cn"): path
           for path in sorted((source / "services").glob("geosite-*.srs"))},
    }
    records = []
    version = 0
    with tempfile.TemporaryDirectory() as work:
        decoded = Path(work) / "rule.json"
        for tag, path in files.items():
            subprocess.run(["sing-box", "rule-set", "decompile", path, "-o", decoded], check=True)
            rules = json.loads(decoded.read_text())["rules"]
            fields = {"ip_cidr"} if tag.startswith("geoip-") else {
                "domain", "domain_suffix", "domain_keyword", "domain_regex"}
            if len(rules) != 1 or not rules[0] or not rules[0].keys() <= fields:
                raise ValueError(f"{tag} 不再是可与外层条件合并的单条目标地址规则")
            data = path.read_bytes()
            payload = zlib.decompress(data[4:])
            if data[:3] != b"SRS" or payload[:1] != b"\x01":
                raise ValueError(f"{path} 的 SRS 头或规则数量不匹配")
            version = max(version, data[3])
            # 保留原始匹配器字节，尤其是早期 SRS 的域名后缀语义。
            records.append(payload[1:])
        count = len(records)
        prefix = bytearray()
        while count >= 128:
            prefix.append((count & 127) | 128)
            count >>= 7
        prefix.append(count)
        destination.mkdir(parents=True, exist_ok=True)
        index = destination / "lookup.srs"
        index.write_bytes(b"SRS" + bytes([version]) + zlib.compress(prefix + b"".join(records), 9))
        subprocess.run(["sing-box", "rule-set", "decompile", index, "-o", decoded], check=True)
        if len(json.loads(decoded.read_text())["rules"]) != len(records):
            raise ValueError("内核读取的索引长度与标签数量不一致")
        (destination / "tags.txt").write_text("\n".join(files) + "\n")


if __name__ == "__main__":
    build_index(Path(sys.argv[1]), Path(sys.argv[2]))
