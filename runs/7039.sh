#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
source "$RUN_REPO/runs/common.bash"
start_run 7039 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [ -z "${RAGON_TEST_WORKSPACE:-}" ]; then
    prepare_run_python
    export_codex
    RAGON_TEST_WORKSPACE="$fixture/src/codex-rs"
fi
cmp "$RUN_REPO/ragon-rs/src/mac_node_update.rs" "$RAGON_TEST_WORKSPACE/ragon/src/mac_node_update.rs"
cd "$RAGON_TEST_WORKSPACE"
test=mac_node_update::tests::a_job_list_or_a_stop_that_fails_in_silence_is_reported_with_its_exit
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test"
finish_run
