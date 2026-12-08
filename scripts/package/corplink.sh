#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
dest=$1
context=${CORPLINK_BUILD_CONTEXT:-colima}
stage=$(mktemp -d "$TMPDIR/lima-runtime.XXXXXX")
trap 'rm -rf "$stage"' EXIT
tag=local-proxy/corplink:local
if [[ $2 == dmg ]]; then
    # 公开分发只使用当前源码构建的 runtime 镜像，不读取或重新标记用户的容器。
    builder=(docker --context "$context" buildx)
    if ! "${builder[@]}" version >/dev/null 2>&1; then
        builder=("$(brew --prefix)/lib/docker/cli-plugins/docker-buildx")
    fi
    DOCKER_CONTEXT="$context" "${builder[@]}" build --target runtime --platform linux/arm64 \
        --build-arg "BUILD_JOBS=${CORPLINK_BUILD_JOBS:-1}" --load \
        --iidfile "$stage/image.id" "$root/providers/corplink"
    tag=$(cat "$stage/image.id")
fi
image=$(docker --context "$context" image inspect --format '{{.Id}} {{.Os}}/{{.Architecture}}' "$tag") || {
    echo '请先在打包 Docker 环境运行 make corplink build，准备飞连生产镜像。' >&2
    exit 1
}
[[ $image == *' linux/arm64' ]] || { echo '飞连镜像必须为 linux/arm64。' >&2; exit 1; }
mkdir -p "$dest"/{bin,licenses,share/lima,scripts/corplink,config}
for binary in colima docker docker-compose; do
    prefix=$(/bin/bash "$root/scripts/package/bottle.sh" "$binary" "$stage/bottles")
    install -m 755 "$prefix/bin/$binary" "$dest/bin/$binary"
    install -m 644 "$prefix/LICENSE" "$dest/licenses/$binary-LICENSE"
    if [[ -f $prefix/NOTICE ]]; then install -m 644 "$prefix/NOTICE" "$dest/licenses/$binary-NOTICE"; fi
done
# 使用同一上游发行版的宿主、guest agent 和模板，避免 Homebrew 新 SDK 抬高 App 最低系统要求。
archive=lima-2.3.0-Darwin-arm64.tar.gz
digest=b7af444bd8f91d3c307477e562f2cf3bd7595d62b9429185e4fa841563578cfc
cached="$LOCAL_PROXY_WORK_DIR/$archive"
verify() { [[ $(shasum -a 256 <"$1" | awk '{print $1}') == "$digest" ]]; }
if [[ ! -f $cached ]] || ! verify "$cached"; then
    curl -qfsSL --proto '=https' --proto-redir '=https' --retry 2 \
        "https://github.com/lima-vm/lima/releases/download/v2.3.0/$archive" -o "$stage/$archive"
    verify "$stage/$archive" || { echo 'Lima 发行包摘要不匹配。' >&2; exit 1; }
    mv -f "$stage/$archive" "$cached"
fi
tar -xzf "$cached" -C "$stage" ./bin/limactl ./bin/lima ./share/lima/templates \
    ./share/lima/lima-guestagent.Linux-aarch64.gz ./share/doc/lima/LICENSE
lima_prefix=$(/bin/bash "$root/scripts/package/bottle.sh" lima "$stage/bottles")
install -m 755 "$lima_prefix/bin/limactl" "$dest/bin/limactl"
mv "$stage/bin/lima" "$dest/bin/"
mv "$stage/share/lima/"* "$dest/share/lima/"
install -m 644 "$stage/share/doc/lima/LICENSE" "$dest/licenses/lima-LICENSE"
install -m 644 "$root/compose.yaml" "$dest/"
install -m 644 "$root/config/corplink.example.json" "$dest/config/"
install -m 644 "$root/scripts/colima.sh" "$dest/scripts/"
install -m 644 "$root"/scripts/corplink/{common,image,service,stack,storage}.sh "$dest/scripts/corplink/"
install -m 644 "$root/providers/corplink/LICENSE" "$dest/licenses/corplink-LICENSE"
install -m 644 "$root/providers/corplink/NOTICE.md" "$dest/licenses/corplink-NOTICE.md"
# 按 ID 导出镜像层。宿主挂载的设备身份、配置和 cookie 都在镜像之外。
id=${image%% *}
printf '%s\n' "$id" > "$dest/image.id"
docker --context "$context" image save "$id" | gzip -1 > "$dest/image.tar.gz"
