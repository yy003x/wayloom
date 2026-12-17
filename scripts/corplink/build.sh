#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
source "$root/scripts/corplink/build-context.sh"
stage=${1:-runtime}
case "$stage" in
    runtime) image=local-proxy/corplink:local ;;
    unit|recovery) image="local-proxy/corplink:$stage" ;;
    *) echo '未知构建阶段' >&2; exit 2 ;;
esac
prepare_build_context
context=$DOCKER_CONTEXT
if docker buildx version >/dev/null 2>&1; then
    builder=(docker buildx)
else
    builder=("$(brew --prefix)/lib/docker/cli-plugins/docker-buildx")
fi
options=(--builder "$context" --load --target "$stage")
if [[ $stage == unit ]]; then options+=(--no-cache-filter unit); fi
"${builder[@]}" build "${options[@]}" --build-arg "BUILD_JOBS=${CORPLINK_BUILD_JOBS:-1}" \
    -t "$image" "$root/providers/corplink"
if [[ ${2:-} == --load-runtime && ( $context != colima || $DOCKER_CONFIG != "$HOME/.wayloom/docker/client" ) ]]; then
    docker --context "$context" save "$image" | (use_colima_environment && docker --context colima load)
fi
