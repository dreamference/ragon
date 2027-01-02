#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux scope=shared kit=none tools=cargo,python3,git,patch
# Issue #6937: a turn goes on when its own account signs in again, once and before the model has answered anything. It ends
# when another account signs in.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6937 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUST_MIN_STACK=16777216
# Read by the build as well as by the tests: the sign-in store of Codex's own tests.
export RAGON_UPSTREAM_TESTS=1
export_codex
(cd "$fixture/src" && patch -p1 --fuzz=0 -s < "$fixture/source/codex-tests/patches/0108-tests-same-account-sign-in.patch")
cd "$fixture/src/codex-rs"
export CARGO_TARGET_DIR=$fixture/target
for name in a_turn_goes_on_when_its_own_account_signs_in_again a_turn_ends_when_another_account_signs_in \
    a_turn_started_while_the_requirements_load_waits_for_them \
    a_turn_that_wrote_text_ends_and_asks_for_the_message_again \
    a_turn_that_ran_a_tool_ends_and_asks_for_the_message_again \
    a_turn_ends_when_the_new_policy_denies_its_model a_turn_outlives_an_unchanged_reload \
    explicit_reloads_apply_local_edits_and_cancel_active_responses; do
    name=suite::v2::application_network::$name
    log=$RUN_EVIDENCE/${name##*::}.log
    cargo test -j "${RAGON_RUN_CARGO_JOBS:-4}" -p codex-app-server --test all "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
done
name=responses_retry::tests::a_turn_outlives_one_sign_in_of_its_own_account
log=$RUN_EVIDENCE/${name##*::}.log
cargo test -j "${RAGON_RUN_CARGO_JOBS:-4}" -p codex-core -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
