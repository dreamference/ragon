#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6223 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO/ragon-docs-rs"
name=a_name_that_is_not_utf8_does_not_stop_the_other_files
cargo test --locked --test index "$name" -- --exact |
    tee "$RUN_EVIDENCE/tests.log"
grep -q '1 passed; 0 failed' "$RUN_EVIDENCE/tests.log"
finish_run
