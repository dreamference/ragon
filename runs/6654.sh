#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6654 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-docs-rs ragon-code-rs ragon-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/source/ragon-docs-rs"

cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"
finish_run
