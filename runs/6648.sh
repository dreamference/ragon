#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6648 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Darwin ]]
copy_source ragon-code-rs ragon-rs
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/source/ragon-code-rs"

cargo clippy --locked --all-targets -- -D warnings 2>&1 | tee "$RUN_EVIDENCE/clippy.log"
finish_run
