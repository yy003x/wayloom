#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
context=${CORPLINK_BUILD_CONTEXT:-colima}
stage=${1:-runtime}
case "$stage" in
    runtime) image=local-proxy/corplink:local ;;
    unit|recovery) image="local-proxy/corplink:$stage" ;;
    *) echo '未知构建阶段' >&2; exit 2 ;;
esac
export DOCKER_CONTEXT="$context"
if docker buildx version >/dev/null 2>&1; then
    builder=(docker buildx)
else
    builder=("$(brew --prefix)/lib/docker/cli-plugins/docker-buildx")
fi
options=(--load --target "$stage")
if [[ $stage == unit ]]; then options+=(--no-cache-filter unit); fi
"${builder[@]}" build "${options[@]}" --build-arg "BUILD_JOBS=${CORPLINK_BUILD_JOBS:-1}" \
    -t "$image" "$root/providers/corplink"
if [[ "$stage" == runtime && "$context" != colima ]]; then
    docker --context "$context" save "$image" | docker --context colima load
fi
