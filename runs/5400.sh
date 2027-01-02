#!/bin/bash
# Run script: bug #5400, the access log of the public page: a cut last line, damaged files,
# the names of Admin changes, merged refusals, interrupted counts and the mark of the address limit (ragon-rs/web/src/public_log.rs,
# ragon-rs/web/src/admin/mod.rs, dreamference/remote/remote_public_web_admin.py).
# est_minutes=6
# The tests write logs of their own in temporary folders: no model, no network, no account.
#   bash runs/5400.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own, PYTHON names python
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$(cd ragon-rs/web && cargo test --lib --test public_policy -- public_log:: the_access_log_names 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 60
py="$("${PYTHON:-python3}" -m pytest -v -p no:cacheprovider tests/test_remote_public_web_cli.py -k "cut_last_line or damaged_file or past_its_first_read or count_in_force or count_it_cannot" 2>&1)" || result=FAIL
printf '%s\n' "$py" | tail -n 20
# By name, so a test that is gone or renamed cannot pass unnoticed.
for name in public_log::tests::restoring_counts_keeps_complete_rows_before_a_cut_last_line \
    public_log::tests::a_row_after_a_cut_one_starts_on_its_own_line \
    public_log::tests::repeated_refusals_of_a_session_share_one_row \
    public_log::tests::the_address_limit_keeps_its_row_after_the_failed_details_are_full \
    public_log::tests::a_tail_longer_than_any_row_is_reported_and_nothing_is_appended \
    public_log::tests::refusals_after_the_first_file_is_full_share_a_row_and_leave_the_marks \
    public_log::tests::an_interrupted_count_leaves_the_old_or_the_new_number \
    public_log::tests::another_process_goes_on_from_the_count_before_an_interrupted_one \
    the_access_log_names_every_change_of_the_admin_rest_api; do
    case "$log" in *"test $name ... ok"*) ;; *) echo "not green: $name"; result=FAIL ;; esac
done
case "$py" in *"23 passed"*) ;; *) echo "not green: the 23 cases of the reader in Python"; result=FAIL ;; esac
echo "RUN-RESULT issue=5400 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
