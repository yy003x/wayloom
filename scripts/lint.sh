#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/dev-env.sh
for file in scripts/*.sh scripts/corplink/*.sh scripts/package/*.sh tests/*.sh; do /bin/bash -n "$file"; done
for file in packaging/windows/guest/init providers/corplink/tests/*.sh; do /bin/sh -n "$file"; done
/usr/bin/python3 - <<'PY'
import ast
from pathlib import Path

for directory in ("scripts", "tests"):
    for path in Path(directory).rglob("*.py"):
        ast.parse(path.read_bytes(), filename=str(path))
PY
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
