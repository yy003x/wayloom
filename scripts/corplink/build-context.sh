#!/bin/bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/../dev-env.sh"
source "$(dirname "${BASH_SOURCE[0]}")/environment.sh"

use_build_colima_environment() {
    use_colima_environment build
}

start_build_colima() {
    local profile=wayloom-build state args
    state=$(profile_state "$profile")
    args=(--profile "$profile" --activate=false --ssh-config=false)
    case $state in
        Absent) start_colima_vm "colima-$profile" "${args[@]}" --runtime docker --cpus 2 --memory 4 --disk 20 >&2 ;;
        Stopped) start_colima_vm "colima-$profile" "${args[@]}" >&2 ;;
        Running) ;;
        *) echo "Colima $profile 当前为 $state，无法准备构建环境。" >&2; return 1 ;;
    esac
}

# 在使用 Docker 的进程中选择配置和 context。相同名字可出现在不同客户端目录中。
prepare_build_context() {
    local script=${BASH_SOURCE[0]}
    if [[ -n ${CORPLINK_BUILD_CONTEXT:-} ]]; then
        export DOCKER_CONFIG="${WAYLOOM_CALLER_DOCKER_CONFIG:-${DOCKER_CONFIG:-$HOME/.docker}}"
        export DOCKER_CONTEXT="$CORPLINK_BUILD_CONTEXT"
    else
        use_build_colima_environment
        /usr/bin/lockf -k "$docker_root/colima-build.lock" /bin/bash "$script" --locked || return 1
        export DOCKER_CONTEXT=colima-wayloom-build
    fi
    docker --context "$DOCKER_CONTEXT" info --format '{{.ServerVersion}}' >/dev/null
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    if [[ ${1:-} == --locked ]]; then use_build_colima_environment; start_build_colima; exit; fi
    prepare_build_context
    printf '%s\n' "$DOCKER_CONTEXT"
fi
