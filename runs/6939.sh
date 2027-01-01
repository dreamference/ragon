#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6939 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
for name in pair_matrix_gives_the_supervised_bridge_its_primary \
    pair_matrix_leaves_an_unconfigured_supervised_bridge_alone \
    pair_matrix_on_a_closed_bridge_folder_fails_only_when_the_bridge_is_set_up \
    pair_matrix_beside_a_folder_it_may_not_read_asks_the_supervisor \
    pair_matrix_prints_no_code_the_supervised_bridge_cannot_redeem; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --profile ci-test -p ragon-launcher --test auth_commands "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
done
for name in a_primary_is_never_read_with_the_authority_of_another_pairing \
    a_pairing_cut_short_leaves_the_former_primary_whole \
    a_failed_pairing_leaves_an_earlier_releases_setup_its_authority \
    a_bridge_reading_during_a_pairing_sees_one_setup_whole \
    a_pairing_that_fails_at_its_last_step_keeps_the_bindings \
    a_primary_without_an_authority_does_not_take_a_former_one; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --profile ci-test -p ragon-chat --lib "bindings::tests::$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "bindings::tests::$name"
done
finish_run
