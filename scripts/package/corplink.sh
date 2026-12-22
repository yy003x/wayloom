#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
source "$root/scripts/corplink/build-context.sh"
dest=$1
stage=$(mktemp -d "$TMPDIR/lima-runtime.XXXXXX")
trap 'rm -rf "$stage"' EXIT
source "$root/scripts/package/inputs.sh"
if [[ -z ${WAYLOOM_DOWNLOAD_INPUTS:-} ]]; then pin_build_downloads "$stage/downloads" corplink; fi
prepare_build_context
context=$DOCKER_CONTEXT
client_config=$DOCKER_CONFIG
package_client=$(mktemp -d "$docker_root/package-client.XXXXXX")
trap 'rm -rf "$stage" "$package_client"' EXIT
export DOCKER_CONFIG="$package_client"
for dir in contexts cli-plugins; do
    if [[ -d $client_config/$dir ]]; then ln -s "$client_config/$dir" "$DOCKER_CONFIG/$dir"; fi
done
# 每次打包只带入拉取基础镜像需要的认证。
python3 - "$client_config/config.json" "$DOCKER_CONFIG/config.json" <<'PY'
import json
import os
import sys
from pathlib import Path

source, target = map(Path, sys.argv[1:])
original = json.loads(source.read_bytes()) if source.is_file() else {}
config = {key: original[key] for key in ("cliPluginsExtraDirs", "proxies") if key in original}
hub = "https://index.docker.io/v1/"
config["auths"] = {key: value for key, value in (original.get("auths") or {}).items()
                   if key in (hub, "docker.io", "index.docker.io", "registry-1.docker.io")}
if not config["auths"]:
    config["auths"][hub] = {}
os.umask(0o077)
with target.open("x") as output:
    json.dump(config, output)
PY
builder=(docker --context "$context" buildx)
if ! "${builder[@]}" version >/dev/null 2>&1; then
    builder=("$(brew --prefix)/lib/docker/cli-plugins/docker-buildx")
fi
# 由 BuildKit 按当前源码复用构建层，已有的本地标签可能属于其他版本。
DOCKER_CONTEXT="$context" "${builder[@]}" build --builder "$context" --target runtime --platform linux/arm64 \
    --build-arg "BUILD_JOBS=${CORPLINK_BUILD_JOBS:-1}" --load --iidfile "$stage/image.id" \
    "$root/providers/corplink"
image=$(docker --context "$context" image inspect --format '{{.Id}} {{.Os}}/{{.Architecture}}' "$(cat "$stage/image.id")")
[[ $image == *' linux/arm64' ]] || { echo '飞连镜像必须为 linux/arm64。' >&2; exit 1; }
mkdir -p "$dest"/{bin,licenses,share/lima,scripts/corplink,config}
# 开发版与发布版都从 App 的 Helpers 目录调用同一个钥匙串工具。
xcrun --sdk macosx swiftc -O -parse-as-library -target arm64-apple-macos14.0 -module-cache-path "$CLANG_MODULE_CACHE_PATH" \
    -file-prefix-map "$root=/src/wayloom" "$root"/scripts/corplink/{keychain,keychain-main}.swift -o "$dest/../../Helpers/wayloom-keychain"
for binary in colima docker docker-compose; do
    prefix=$(/bin/bash "$root/scripts/package/bottle.sh" "$binary" "$stage/bottles")
    install -m 755 "$prefix/bin/$binary" "$dest/bin/$binary"
    install -m 644 "$prefix/LICENSE" "$dest/licenses/$binary-LICENSE"
    if [[ -f $prefix/NOTICE ]]; then install -m 644 "$prefix/NOTICE" "$dest/licenses/$binary-NOTICE"; fi
done
# 使用同一上游发行版的宿主、guest agent 和模板，避免 Homebrew 新 SDK 抬高 App 最低系统要求。
archive=lima-2.3.0-Darwin-arm64.tar.gz
digest=$lima_archive_digest
packaging_archive "$digest" "$stage/$archive" curl -qfsSL --proto '=https' --proto-redir '=https' --retry 2 \
    "https://github.com/lima-vm/lima/releases/download/v2.3.0/$archive" -o
tar -xzf "$stage/$archive" -C "$stage" ./bin/limactl ./bin/lima ./share/lima/templates \
    ./share/lima/lima-guestagent.Linux-aarch64.gz ./share/doc/lima/LICENSE
lima_prefix=$(/bin/bash "$root/scripts/package/bottle.sh" lima "$stage/bottles")
install -m 755 "$lima_prefix/bin/limactl" "$dest/bin/limactl"
mv "$stage/bin/lima" "$dest/bin/"
mv "$stage/share/lima/"* "$dest/share/lima/"
install -m 644 "$stage/share/doc/lima/LICENSE" "$dest/licenses/lima-LICENSE"
install -m 644 "$root/compose.yaml" "$dest/"
install -m 644 "$root/config/corplink.example.json" "$dest/config/"
install -m 644 "$root"/scripts/{colima,download-cache}.sh "$dest/scripts/"
install -m 644 "$root"/scripts/corplink/{common,environment,image,service,stack,storage-guard}.sh "$dest/scripts/corplink/"
install -m 644 "$root"/scripts/corplink/{image-input,bounded-command}.pl "$dest/scripts/corplink/"
install -m 644 "$root/scripts/corplink/compose.password.yaml" "$dest/scripts/corplink/"
install -m 644 "$root/providers/corplink/LICENSE" "$dest/licenses/corplink-LICENSE"
install -m 644 "$root/providers/corplink/NOTICE.md" "$dest/licenses/corplink-NOTICE.md"
# 按 ID 导出镜像层。宿主挂载的设备身份、配置和 cookie 都在镜像之外。
id=${image%% *}
printf '%s\n' "$id" > "$dest/image.id"
docker --context "$context" image save "$id" | gzip -1 > "$dest/image.tar.gz"
