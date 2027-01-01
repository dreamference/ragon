#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
source "$RUN_REPO/runs/common.bash"
start_run 6610 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [ -z "${RAGON_TEST_WORKSPACE:-}" ]; then
    export_codex
    RAGON_TEST_WORKSPACE="$fixture/src/codex-rs"
fi
for file in src/node_update.rs tests/node_update_command_host.rs; do
    cmp "$RUN_REPO/ragon-rs/$file" "$RAGON_TEST_WORKSPACE/ragon/$file"
done
cd "$RAGON_TEST_WORKSPACE"
tests=(
    node_update::tests::retry_clears_swap_journal_when_restored_old_version_cannot_start
    node_update::tests::interrupted_recovery_clears_swap_journal_even_when_the_old_service_stays_down
    node_update::tests::interrupted_recovery_restarts_a_running_advisor_when_the_old_service_stays_down
    node_update::tests::an_interrupted_update_is_recovered_when_the_new_launcher_does_not_work
)
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib -- --exact "${tests[@]}" \
    2>&1 | tee "$RUN_EVIDENCE/tests.log"
for test in "${tests[@]}"; do grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/tests.log"; done
host_tests=(
    an_interrupted_update_is_recovered_when_the_failed_launcher_cannot_remove_its_sidecar_rules
    an_update_is_rolled_back_when_the_failed_launcher_cannot_remove_its_sidecar_rules
)
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --test node_update_command_host -- --exact "${host_tests[@]}" \
    2>&1 | tee "$RUN_EVIDENCE/host-tests.log"
for test in "${host_tests[@]}"; do grep -Fxq "test $test ... ok" "$RUN_EVIDENCE/host-tests.log"; done
finish_run
