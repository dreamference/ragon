#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6654 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-docs-rs ragon-code-rs ragon-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/source/ragon-docs-rs"

# Strict expected failure for bug #6654. An unexpected pass fails this check.
if cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"; then
    echo "XPASS bug #6654"
else
    grep -Fq 'write!(out, "{} 0 obj\n"' "$RUN_EVIDENCE/clippy.log"
    grep -Fq 'write!(out, "{offset:010} 00000 n \n"' "$RUN_EVIDENCE/clippy.log"
    if [[ $(uname -s) == Darwin ]]; then
        grep -Fxq 'error: function `wait_for` is never used' "$RUN_EVIDENCE/clippy.log"
        grep -Fxq 'error: struct `Killed` is never constructed' "$RUN_EVIDENCE/clippy.log"
    fi
    echo "XFAIL bug #6654"
fi
exit 1
