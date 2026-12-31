#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6484 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
cargo test --release -j "${RAGON_RUN_CARGO_JOBS:-4}" -p ragon-sync --test cli_commands disable_from_another_home_leaves_the_main_unit -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/sync.log"
expect_cargo_pass "$RUN_EVIDENCE/sync.log" disable_from_another_home_leaves_the_main_unit
cargo test --release -j "${RAGON_RUN_CARGO_JOBS:-4}" -p ragon-sync --test other_home_race \
    a_unit_that_appears_during_a_command_from_another_home_is_left_alone -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/sync-race.log"
expect_cargo_pass "$RUN_EVIDENCE/sync-race.log" a_unit_that_appears_during_a_command_from_another_home_is_left_alone
cargo test --release -j "${RAGON_RUN_CARGO_JOBS:-4}" -p ragon-chat --test other_home start_and_stop_from_another_home_leave_the_main_unit -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/chat.log"
expect_cargo_pass "$RUN_EVIDENCE/chat.log" start_and_stop_from_another_home_leave_the_main_unit
# The automations crate is its own workspace; its script builds it from a copy.
CARGO_BUILD_JOBS="${RAGON_RUN_CARGO_JOBS:-4}" sh "$fixture/source/ragon-rs/automations-cli/test.sh" --release \
    --test enable enable_from_another_home_leaves_the_main_scheduler -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/automations.log"
expect_cargo_pass "$RUN_EVIDENCE/automations.log" enable_from_another_home_leaves_the_main_scheduler
finish_run
