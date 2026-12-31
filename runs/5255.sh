#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5255 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [ -z "${RAGON_TEST_WORKSPACE:-}" ]; then
    prepare_run_python
    export_codex
    RAGON_TEST_WORKSPACE="$fixture/src/codex-rs"
fi
for source in node_job_macos node_pairing; do
    cmp "$RUN_REPO/ragon-rs/src/$source.rs" "$RAGON_TEST_WORKSPACE/ragon/src/$source.rs"
done
cd "$RAGON_TEST_WORKSPACE"
for name in a_primarys_status_start_and_stop_are_requests_a_mac_knows \
    a_primarys_status_start_and_stop_are_answered_by_ragon_server; do
    test="node_job_macos::tests::$name"
    cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$test" -- --exact \
        2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$test"
done
finish_run
