#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6648 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Darwin ]]
copy_source ragon-code-rs ragon-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/source/ragon-code-rs"

# Strict expected failure for bug #6648. An unexpected pass fails this check.
if cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"; then
    echo "XPASS bug #6648"
else
    grep -Fxq 'error: field `runtime` is never read' "$RUN_EVIDENCE/clippy.log"
    grep -Fq 'runtime: Option<std::ffi::OsString>' "$RUN_EVIDENCE/clippy.log"
    echo "XFAIL bug #6648"
fi
exit 1
