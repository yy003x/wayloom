#!/bin/bash
set -euo pipefail

source "$(dirname "$0")/environment.sh"
profile=wayloom-build
context=${CORPLINK_BUILD_CONTEXT:-colima-$profile}
if [[ $context == "colima-$profile" ]]; then
    if [[ ${1:-} != --locked ]]; then
        # 编译、打包或多个源码目录同时首次使用时，只启动一次构建虚拟机。
        lock_dir="$HOME/.wayloom/docker"
        (umask 077 && mkdir -p "$lock_dir")
        exec /usr/bin/lockf -k "$lock_dir/colima-build.lock" /bin/bash "$0" --locked
    fi
    source "$(dirname "$0")/../colima.sh"
    /bin/bash "$(dirname "$0")/import-colima.sh"
    state=$(profile_state "$profile")
    args=(--profile "$profile" --activate=false --ssh-config=false)
    case $state in
        Absent) colima start "${args[@]}" --runtime docker --cpus 2 --memory 4 --disk 20 >&2 ;;
        Stopped) colima start "${args[@]}" >&2 ;;
        Running) ;;
        *) echo "Colima $profile 当前为 $state，无法准备构建环境。" >&2; exit 1 ;;
    esac
fi

# 只有已连通的 context 才能交给调用者。启动日志和连接错误保留在标准错误。
docker --context "$context" info --format '{{.ServerVersion}}' >/dev/null
printf '%s\n' "$context"
