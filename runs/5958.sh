#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5958 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [ -z "${RUN_CODEX_WORKSPACE:-}" ]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/update.rs" ragon/src/update.rs
cmp "$RUN_REPO/ragon-rs/src/update_e2e.rs" ragon/src/update_e2e.rs
test=update::e2e::an_update_stopped_after_the_launcher_is_finished_by_the_next_one
cargo test --release -p ragon-launcher --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/update.log"
grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/update.log"
finish_run
