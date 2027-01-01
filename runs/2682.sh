#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-2682}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-2682-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 2682 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs contracts
rm -f "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target"
jobs=(-j "${CARGO_BUILD_JOBS:-4}")
while read -r crate test_file test_name; do
    log="$RUN_EVIDENCE/$test_name.log"
    cargo test "${jobs[@]}" --manifest-path "$fixture/source/ragon-rs/$crate/Cargo.toml" --test "$test_file" "$test_name" -- --exact > "$log" 2>&1 ||
        { tail -n 30 "$log"; exit 1; }
    expect_cargo_pass "$log" "$test_name"
done <<'TESTS'
automations-sched scheduler a_stale_queue_entry_whose_record_is_damaged_does_not_run_again
automations-sched scheduler a_saved_request_whose_record_is_damaged_does_not_run_again
automations-sched scheduler a_stale_queue_entry_without_an_id_does_not_run_beside_a_damaged_record
automations-sched scheduler a_due_queue_entry_with_unknown_record_metadata_waits
automations-sched scheduler a_stale_queue_entry_whose_record_cannot_be_read_does_not_run_again
automations-sched scheduler a_due_time_whose_run_left_a_damaged_record_does_not_run_again
automations-sched scheduler a_terminal_legacy_queue_entry_does_not_fan_out
automations-sched scheduler a_terminal_write_retry_does_not_fan_out
automations-sched scheduler an_unread_run_from_before_clock_rollback_is_not_replayed
TESTS
finish_run
