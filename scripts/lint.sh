#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/dev-env.sh
for file in scripts/*.sh scripts/corplink/*.sh tests/*.sh; do /bin/bash -n "$file"; done
/usr/bin/python3 -c 'import ast, pathlib; ast.parse(pathlib.Path("scripts/diagnostics.py").read_text())'
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
