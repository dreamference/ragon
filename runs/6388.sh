#!/usr/bin/env bash
# Tracker #6388: a Matrix automation report survives a server error and a bridge that stops before sending it.
# Stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6388 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# Fresh file times, so a shared build folder cannot keep an older build.
find . -type f -exec touch {} +
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
n=0
for one in ragon-chat:matrix:report ragon-chat:accounts:validation_during_poll; do
    IFS=: read -r package kind name <<< "$one"
    if [[ "$kind" == lib ]]; then which=(--lib); else which=(--test "$kind"); fi
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p "$package" "${which[@]}" -- "$name" 2>&1 | tee "$RUN_EVIDENCE/cargo-$n.log"
    n=$((n + 1))
done
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in matrix_automation_report_retries_after_homeserver_send_error matrix_report_queued_when_the_bridge_stops_is_sent_after_a_restart \
    matrix_waiting_report_is_dropped_when_paired_again_between_polls matrix_report_handed_over_before_a_new_pairing_is_not_sent_after_it \
    matrix_waiting_report_without_its_pairing_is_dropped matrix_report_refused_in_one_room_is_not_repeated_in_the_other \
    matrix_report_pairing_change_during_first_room_check_stops_delivery matrix_report_pairing_change_during_later_room_check_stops_delivery \
    matrix_report_pairing_change_during_rate_limit_stops_retry \
    matrix_waiting_report_survives_equal_primary_rewrite matrix_waiting_report_survives_binding_key_renewal \
    matrix_waiting_report_is_dropped_when_owner_changes_with_same_key matrix_waiting_report_is_dropped_when_binding_account_changes_with_same_key \
    validation_during_poll_interrupted_by_sign_in_leaves_the_automation_cursor; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
