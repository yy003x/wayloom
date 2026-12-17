#!/bin/bash
# 用自己的标签、卷和 Compose 项目运行两个镜像，不操作真实容器或登录态。
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/dev-env.sh
tmp=$(mktemp -d "$TMPDIR/images.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
export CORPLINK_DATA_DIR="$tmp/data" CORPLINK_STATE_DIR="$tmp"
export WAYLOOM_CALLER_DOCKER_CONFIG="${WAYLOOM_CALLER_DOCKER_CONFIG:-${DOCKER_CONFIG:-$HOME/.docker}}"
HOME="$tmp/home" source scripts/corplink/common.sh
source scripts/corplink/image.sh
source "$root/scripts/corplink/build-context.sh"
prepare_build_context
docker_context=$DOCKER_CONTEXT
project="localproxytest$(uuidgen | tr -d - | tr A-Z a-z)"
repo="local-proxy/test-$project"
base=local-proxy/corplink:local
compose() { compose_file "$tmp/compose.json" -p "$project" "$@"; }
# 此隔离服务用 sleep 持有数据卷，Docker 根据容器内的健康检查确认就绪。
test_service_state() {
    local id health
    id=$(compose ps -q "$1") || return
    health=$(dc inspect -f '{{.State.Health.Status}}' "$id") || return
    case "$health" in healthy) echo ready ;; unhealthy) echo failed ;; *) echo connecting ;; esac
}
switch_test_image() { switch_image "$@" test_service_state; }
cleanup() {
    compose down -v >/dev/null 2>&1 || true
    if [[ -n ${seed:-} ]]; then dc rm "$seed" >/dev/null 2>&1 || true; fi
    for tag in previous local new first; do dc image rm "$repo:$tag" >/dev/null 2>&1 || true; done
    rm -rf "$tmp"
}
trap cleanup EXIT
# 完整测试已有 recovery。单独验证镜像时优先复用已有镜像，空的构建环境则先准备它。
if dc image inspect local-proxy/corplink:recovery >/dev/null 2>&1; then
    base=local-proxy/corplink:recovery
elif ! dc image inspect "$base" >/dev/null 2>&1; then
    /bin/bash "$root/scripts/corplink/build.sh" recovery
    base=local-proxy/corplink:recovery
fi
dc tag "$base" "$repo:first"
seed=$(dc create --entrypoint /bin/sleep "$repo:first" 60)
dc commit --change "LABEL io.localproxy.test=$project" "$seed" "$repo:new" >/dev/null
jq -n --arg image "$repo:local" '{
    services:{client:{image:$image,pull_policy:"never",entrypoint:["/bin/sleep","300"],stop_grace_period:"1s",volumes:["session:/data"],
        healthcheck:{test:["CMD","test","!","-e","/unusable"],interval:"1s",timeout:"1s",retries:1}}},
    volumes:{session:{}}
}' >"$tmp/compose.json"
dc tag "$repo:first" "$repo:local"
first_image=$(dc image inspect -f '{{.Id}}' "$repo:first")
new_image=$(dc image inspect -f '{{.Id}}' "$repo:new")
printf '%s\n' "$first_image" >"$tmp/image.id"
start_bundle_image "$tmp" '' "$repo" client test_service_state
[[ $(cat "$control/image-selection") == "bundle $first_image" ]]
id=$(compose ps -q client)
dc exec "$id" /bin/sh -c 'echo persistent > /data/marker'
printf '%s\n' "$new_image" >"$tmp/image.id"
dc image save "$new_image" | gzip -1 >"$tmp/image.tar.gz"
start_bundle_image "$tmp" "$id" "$repo" client test_service_state
[[ $(cat "$control/image-selection") == "bundle $new_image" ]]
start_bundle_image "$tmp" "$(compose ps -q client)" "$repo" client test_service_state
switch_test_image rollback "$(compose ps -q client)" "$repo" client
start_bundle_image "$tmp" "$(compose ps -q client)" "$repo" client test_service_state
[[ $(cat "$control/image-selection") == "manual $first_image" ]]
id=$(compose ps -q client)
[[ $(dc inspect -f '{{.Image}}' "$id") == "$(dc image inspect -f '{{.Id}}' "$repo:first")" ]]
[[ $(dc image inspect -f '{{.Id}}' "$repo:previous") == "$(dc image inspect -f '{{.Id}}' "$repo:new")" ]]
[[ $(dc exec "$id" cat /data/marker) == persistent ]]
check_failed_switch() {
    if switch_test_image up "$id" "$repo" client >"$tmp/failed" 2>&1; then fail '错误镜像被接受'; fi
    id=$(compose ps -q client)
    [[ $(dc inspect -f '{{.Image}}' "$id") == "$(dc image inspect -f '{{.Id}}' "$repo:first")" ]]
    [[ $(dc image inspect -f '{{.Id}}' "$repo:previous") == "$(dc image inspect -f '{{.Id}}' "$repo:new")" ]]
    [[ $(dc exec "$id" cat /data/marker) == persistent ]]
    dc image rm "$broken" >/dev/null
}
# 分别覆盖未能启动、已启动但未就绪两种失败，恢复后仍能回到另一版本。
mkdir "$tmp/empty"
broken=$(tar -cf - -C "$tmp/empty" . | dc image import - "$repo:local")
check_failed_switch
touch "$tmp/unusable"
dc cp "$tmp/unusable" "$seed:/unusable"
broken=$(dc commit "$seed" "$repo:local")
check_failed_switch
echo '镜像升级、重复 up、回退、失败恢复与数据卷保留验收通过。'
