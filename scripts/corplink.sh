#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
case ${1:-} in
    '') exec /bin/bash scripts/help.sh corplink ;;
    start) exec /bin/bash scripts/corplink/stack.sh start ;;
    stop-all) exec /bin/bash scripts/corplink/stack.sh stop ;;
    rollback|build)
        if [[ -z ${CORPLINK_STATE_DIR:-} && -z ${CORPLINK_DATA_DIR:-} ]]; then
            source scripts/corplink/common.sh
            /bin/bash scripts/corplink/storage-guard.sh
        fi
        exec /bin/bash scripts/corplink/service.sh "$1" ;;
    stop) exec /bin/bash scripts/corplink/service.sh stop ;;
    auth) exec /bin/bash scripts/corplink/auth.sh ;;
    logs|check) exec /bin/bash scripts/corplink/check.sh "$@" ;;
    *) echo '未知飞连子命令，请运行 make corplink 查看用法。' >&2; exit 2 ;;
esac
