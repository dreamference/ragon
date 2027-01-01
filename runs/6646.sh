#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6646 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-web-rs ragon-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/source/ragon-web-rs"

# Strict expected failure for bug #6646. An unexpected pass fails this check.
if cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"; then
    echo "XPASS bug #6646"
else
    grep -Fxq 'error: items after a test module' "$RUN_EVIDENCE/clippy.log"
    grep -Fq 'pub fn with_stdout(' "$RUN_EVIDENCE/clippy.log"
    echo "XFAIL bug #6646"
fi
exit 1
