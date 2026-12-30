#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5615 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in review_5615_incomplete_family_retries_without_deleting \
    last_5615_archived_tombstone_allows_the_next_change \
    last_5615_mixed_family_archives_only_live_members \
    last_5615_day_two_incomplete_scan_retries \
    last_5615_day_eight_incomplete_scan_retries \
    last_5615_restart_after_archive_allows_the_next_change \
    reviewer_5615_crash_before_recorded_time_keeps_late_turn_and_holds_family \
    active_writer_defers_archive_until_the_next_cycle \
    day_three_turn_keeps_the_archive \
    day_three_unarchive_keeps_the_conversation \
    archive_hold_suppresses_publication_after_restart \
    review_5615_kept_grandchild_is_private_in_every_cycle \
    review_5615_turn_started_inside_delete_survives_restart \
    tombstone_preserves_unsynced_offline_turns \
    tombstone_preserves_a_rollout_the_hub_never_had \
    tombstone_preserves_unsynced_turns_of_a_subagent \
    a_kept_conversation_is_told_once_and_named_in_the_status_while_it_is_here \
    a_fully_synced_conversation_is_still_deleted_whatever_its_files; do
    cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --test sync \
        "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
