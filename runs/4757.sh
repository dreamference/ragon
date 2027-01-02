#!/usr/bin/env bash
# est_minutes=35 needs=none platform=mac scope=platform-specific kit=none tools=cargo,git,python3.11
# Issue #4757: an update of a Mac node to the version it runs that fails before the engine folder is
# moved aside leaves the live engine in place, and the daemon starts again. The tests make their own node
# in a temporary folder; the machine's own node is not touched.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4757 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/mac_node_update.rs" "$fixture/src/codex-rs/ragon/src/mac_node_update.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    a_same_version_update_that_fails_before_the_engine_is_moved_leaves_the_live_engine
    an_engine_folder_that_was_there_under_the_new_versions_name_survives_a_failed_update
    updating_to_the_installed_version_replaces_its_folder_and_a_failure_puts_it_back
    an_unhealthy_update_puts_the_old_ragon_and_engine_back_and_starts_them
    a_good_update_runs_the_new_ragon_and_engine_and_keeps_the_old_engine_for_a_rollback
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/mac_node_update::tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test mac_node_update::tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
