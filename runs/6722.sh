#!/usr/bin/env bash
# Tracker #6722: a sign-in whose save fails keeps the old sign-in and its pairings, also when a step of the rollback fails.
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6722 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = [%s]\n' '"primary-store"' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-primary-store --lib 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in a_rollback_with_a_failing_step_still_restores_the_credential \
    a_pairing_that_could_not_be_put_back_returns_with_a_later_write \
    a_pairing_that_could_not_be_put_back_goes_with_its_sign_in \
    a_waiting_pairing_stays_with_the_account_that_signs_in_again \
    a_link_that_still_waits_does_not_hold_up_the_others \
    a_pairing_is_never_without_a_durable_place \
    a_pairing_waits_while_a_folder_stands_in_its_place \
    a_pairing_waits_while_a_file_that_is_none_stands_in_its_place \
    a_waiting_link_gives_way_only_to_one_that_its_reader_accepts \
    a_waiting_pairing_that_cannot_be_looked_at_is_not_taken_for_none \
    a_folder_in_the_place_of_a_waiting_pairing_does_not_hold_up_another_sign_in \
    an_old_credential_is_not_put_beside_a_new_record_that_would_take_it_up; do
    grep -Fx "test tests::$name ... ok" "$RUN_EVIDENCE/cargo-0.log" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
