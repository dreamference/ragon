#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5635 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cp -R "$RUN_REPO/ragon-rs" "$fixture/crates"
rm "$fixture/crates/Cargo.toml"
cd "$fixture/crates/sync"
cargo test --release --test live -- --exact attach_to_running_turn_exposes_stop |
    tee "$RUN_EVIDENCE/regression.log"
grep -Eq '^test result: ok\. 1 passed' "$RUN_EVIDENCE/regression.log"
finish_run
