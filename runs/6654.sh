#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6654 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-docs-rs ragon-code-rs ragon-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/source/ragon-docs-rs"

# Strict expected failure for bug #6654. Run unmasked to record the raw failure.
if [[ ${RUN_UNMASK_6654:-0} == 1 ]]; then
    cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"
elif cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"; then
    echo 'Unexpected pass for bug #6654' >&2
    exit 1
else
    grep -q 'clippy::err.expect' "$RUN_EVIDENCE/clippy.log"
fi
finish_run
