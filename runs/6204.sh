#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3,git
# covers: the writers of config.toml at the start of a session keep a linked file a link, and so does ragon-skills.toml.
# Unix links only; what Windows does with the file is in 6204.ps1.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6204 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
copy_source ragon-rs
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
acl=kept::tests::a_linked_file_keeps_its_access_list
if [[ $RUN_PLATFORM == mac ]]; then acl=kept::tests::a_linked_file_keeps_its_mac_access_list; fi
for name in tests::a_start_keeps_a_linked_config_toml "$acl" \
    kept::tests::the_file_read_is_the_file_written kept::tests::plain_writers_use_private_staging_files \
    kept::tests::linked_writers_use_private_staging_files kept::tests::keeping_an_owner_either_sets_it_or_reports_denial \
    settings::tests::a_linked_file_stays_a_link_and_its_target_is_written \
    settings::tests::a_file_that_cannot_be_read_is_not_written_over \
    settings::tests::a_linked_file_that_cannot_be_read_is_not_written_over \
    settings::tests::a_link_moved_during_a_change_does_not_move_the_write \
    settings::tests::two_changes_at_once_are_both_kept \
    tests::enabling_an_offered_skill_needs_no_lock tests::enabling_an_offered_skill_leaves_a_file_that_is_not_toml \
    tests::enable_reports_catalogue_errors_without_writable_settings \
    tests::disabling_a_skill_keeps_a_linked_settings_file \
    kept::recovery_tests::a_file_saved_just_before_the_old_one_is_put_back_stays \
    kept::recovery_tests::a_failed_write_of_the_new_file_puts_nothing_back \
    kept::recovery_tests::a_backup_left_from_another_time_is_not_used_again \
    kept::recovery_tests::a_half_done_replacement_puts_the_old_file_back \
    kept::recovery_tests::a_half_done_replacement_keeps_both_when_another_file_took_the_name; do
    log="$RUN_EVIDENCE/skills-${name##*::}.log"
    (cd "$fixture/source/ragon-rs/skills" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target-skills" cargo test --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export_codex
for name in \
    tests::configure_codex_home_preserves_config_symlink \
    compaction::tests::a_session_hook_registration_keeps_a_linked_config \
    advise::tests::an_advisor_registration_keeps_a_linked_config; do
    log="$RUN_EVIDENCE/launcher-${name##*::}.log"
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target" cargo test -p ragon-launcher --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
