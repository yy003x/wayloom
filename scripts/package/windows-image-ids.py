import hashlib
import json
import sys
import tarfile


def image_ids(archive, tag):
    def read(path):
        return archive.extractfile(path).read()

    def blob(digest):
        algorithm, value = digest.split(":", 1)
        if algorithm != "sha256":
            raise ValueError("飞连镜像需要 SHA-256 摘要")
        data = read("blobs/sha256/" + value)
        if hashlib.sha256(data).hexdigest() != value:
            raise ValueError("归档内容与镜像摘要不一致")
        return json.loads(data)

    # Docker 导出同时提供经典和 OCI 目录。两个目录必须指向同一标签的配置。
    names = {tag, "docker.io/" + tag}
    legacy, = (item for item in json.loads(read("manifest.json")) if names.intersection(item["RepoTags"] or []))
    matches = []
    for item in json.loads(read("index.json"))["manifests"]:
        labels = item.get("annotations", {})
        name = labels.get("io.containerd.image.name") or labels.get("org.opencontainers.image.ref.name")
        if name not in names and name != tag.rsplit(":", 1)[-1]:
            continue
        manifest = blob(item["digest"])
        config_id = manifest["config"]["digest"]
        if legacy["Config"] == "blobs/" + config_id.replace(":", "/", 1):
            matches.append((item["digest"], config_id))
    (manifest_id, config_id), = matches
    config = blob(config_id)
    if (config["os"], config["architecture"]) != ("linux", "amd64"):
        raise ValueError("Windows 飞连镜像需要 linux/amd64")
    return manifest_id, config_id


if __name__ == "__main__":
    with tarfile.open(sys.argv[1]) as archive:
        print(*image_ids(archive, sys.argv[2]), sep="\n")
