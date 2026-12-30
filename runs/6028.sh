#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6028 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cmp "$RUN_REPO/ragon-rs/src/mac_node_update.rs" "$fixture/src/codex-rs/ragon/src/mac_node_update.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    mac_node_update::tests::an_engine_that_cannot_complete_is_rolled_back
    mac_node_update::tests::the_canary_reaches_the_engine_at_every_listen_address
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for test in "${tests[@]}"; do
    grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
