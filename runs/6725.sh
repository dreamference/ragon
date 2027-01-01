#!/usr/bin/env bash
# Tracker #6725: a sync agent stopped while its `ragon archive` command runs tries the deletion again, and keeps a
# conversation that changed meanwhile; a family still finishes offline or after failures, and compression is no
# change. No file moves before the intent is saved, a restart finishes it with no hub found, and only the verified
# family is archived; the seven days start once the whole family was seen archived. A hub on loopback and a
# stand-in `ragon`; no model or GPU.
# est_minutes=12 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6725 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in an_archive_that_never_ran_is_retried a_family_archived_only_in_part_is_finished \
    a_turn_after_an_interrupted_archive_keeps_the_conversation a_family_archive_survives_an_offline_first_cycle \
    an_interrupted_archive_is_finished_without_the_hub a_family_archive_that_failed_is_finished_later \
    a_rollout_compressed_after_its_archive_is_deleted_after_the_grace \
    an_intent_saved_with_a_compressed_name_still_matches an_archive_waits_until_its_intent_is_saved \
    a_restarted_agent_that_finds_no_hub_finishes_the_archive a_retry_archives_only_the_family_it_verified \
    a_subagent_that_changed_during_the_archive_stays_live the_grace_starts_at_the_first_verified_archive; do
    cargo test --manifest-path "$fixture/source/ragon-rs/sync/Cargo.toml" --test sync \
        "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
