#!/bin/bash
set -euo pipefail
source "$(dirname "$0")/colima.sh"
require_tool colima
require_tool jq

state=$(profile_state)
if [[ "$state" == Running ]]; then
    echo 'Colima default 已运行。'
    exit 0
fi

require_tool docker
case "$state" in
    Absent)
        colima start --profile default --activate=false --ssh-config=false --runtime docker \
            --cpus 1 --memory 1 --disk 10 ;;
    Stopped) colima start --profile default --activate=false ;;
    *) echo "Colima default 当前为 $state，请用 colima status 查看。" >&2; exit 1 ;;
esac
docker --context colima info --format '{{.ServerVersion}}' >/dev/null
echo 'Colima default 和 Docker 已就绪。'
