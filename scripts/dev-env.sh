#!/bin/bash
# 可由 Bash 入口加载，也可用 bash scripts/dev-env.sh <命令> 运行单个开发工具。
local_proxy_dev_env() {
    local root checkout
    root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P) || return 1
    source "$root/.env.example" || return 1
    if [[ -f $root/.env ]]; then source "$root/.env" || return 1; fi
    checkout=$(printf '%s' "$root" | cksum) || return 1
    WAYLOOM_DEV_ROOT=$(python3 "$root/scripts/dev-root.py") || return 1
    export WAYLOOM_DEV_ROOT
    export LOCAL_PROXY_WORK_DIR="$WAYLOOM_DEV_ROOT/build/${checkout%% *}"
    (umask 077 && mkdir -p "$WAYLOOM_DEV_ROOT/build") || return 1
    # 不同源码检出各自保留编译缓存和测试数据。
    mkdir -m 700 "$LOCAL_PROXY_WORK_DIR" 2>/dev/null || {
        [[ -d $LOCAL_PROXY_WORK_DIR && ! -L $LOCAL_PROXY_WORK_DIR && -O $LOCAL_PROXY_WORK_DIR ]] || {
            echo "不可使用临时工作目录：$LOCAL_PROXY_WORK_DIR" >&2
            return 1
        }
        chmod 700 "$LOCAL_PROXY_WORK_DIR" || return 1
    }
    export TMPDIR="$WAYLOOM_DEV_ROOT/tmp"
    export CARGO_TARGET_DIR="$LOCAL_PROXY_WORK_DIR/target"
    export CARGO_HOME="$LOCAL_PROXY_WORK_DIR/cargo"
    export GOPATH="$LOCAL_PROXY_WORK_DIR/go"
    export GOCACHE="$LOCAL_PROXY_WORK_DIR/go-build"
    export GOMODCACHE="$LOCAL_PROXY_WORK_DIR/go-mod"
    export npm_config_cache="$LOCAL_PROXY_WORK_DIR/npm"
    export PYTHONPYCACHEPREFIX="$LOCAL_PROXY_WORK_DIR/python"
    export CLANG_MODULE_CACHE_PATH="$LOCAL_PROXY_WORK_DIR/modules"
    export SWIFT_MODULECACHE_PATH="$CLANG_MODULE_CACHE_PATH"
    (umask 077 && mkdir -p "$TMPDIR" "$CARGO_TARGET_DIR" "$CARGO_HOME" "$CLANG_MODULE_CACHE_PATH")
}
local_proxy_dev_env || { return 1 2>/dev/null || exit 1; }
if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    if [[ ${1:-} == --configure-cargo ]]; then
        # Cargo 不自动加载 .env。给直接执行 cargo 的终端写入当前工作区的本机配置。
        cd "$(dirname "$0")/.." || exit 1
        python3 - <<'PY'
import json
import os
from pathlib import Path

path = Path(".cargo/config.toml")
header = "# 本机配置由 scripts/dev-env.sh --configure-cargo 生成。\n"
content = header + "[build]\ntarget-dir = " + json.dumps(os.environ["CARGO_TARGET_DIR"]) + "\n"
if path.exists() and not path.read_text().startswith(header):
    raise SystemExit(f"{path} 已有自定义配置，请保留它并合并 build.target-dir")
path.parent.mkdir(exist_ok=True)
path.write_text(content)
print(f"Cargo 编译目录：{os.environ['CARGO_TARGET_DIR']}")
PY
        exit $?
    fi
    exec "$@"
fi
