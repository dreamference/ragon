#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6024 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cmp "$RUN_REPO/ragon-rs/src/mac_node_update.rs" "$fixture/src/codex-rs/ragon/src/mac_node_update.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
test=mac_node_update::tests::a_second_update_cannot_remove_the_first_ones_staged_files
cargo test --release -p ragon-launcher --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/tests.log"
finish_run
