#!/bin/bash
# Run script for tracker #5095: the plan of remote setup lists each hooks name it closes; hooks off says what to mend.
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# The commands go through the command line's own parser. The box, Cloudflare and the ACME client are stand-ins.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5095 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]] || {
    printf '%s\n' 'RUN_HEAD is not the head of RUN_REPO' >&2
    exit 1
}
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source" || exit 1
file=tests/test_remote_hooks_closure.py
run_pytest 21 "$file::test_setup_plan_names_switch_only_hooks" \
    "$file::test_the_setup_plan_lists_a_name_that_only_the_switch_has" \
    "$file::test_the_setup_plan_lists_both_names_when_the_files_differ" \
    "$file::test_the_setup_plan_lists_a_name_that_only_the_cleanup_record_has" \
    "$file::test_the_setup_plan_lists_an_open_switch_without_a_name" \
    "$file::test_the_setup_plan_lists_no_hooks_name_that_stays_as_it_is" \
    "$file::test_off_names_the_field_of_a_cleanup_record_without_a_name" \
    "$file::test_off_says_how_to_go_on_without_a_cleanup_record_that_lacks_more_than_the_name" \
    "$file::test_off_offers_no_name_that_is_not_one_for_a_cleanup_record" \
    "$file::test_off_says_that_the_zone_of_the_switchs_name_was_not_found" \
    "$file::test_off_says_that_the_zone_of_the_recorded_name_was_not_found" \
    "$file::test_setup_closes_no_name_that_came_while_it_asked" \
    "$file::test_setup_closes_nothing_on_a_box_it_did_not_show" \
    "$file::test_setup_stops_when_a_shown_name_went_while_it_asked" \
    "$file::test_off_keeps_the_cleanup_record_of_a_name_that_nothing_confirms" \
    "$file::test_the_step_that_off_names_clears_a_name_that_nothing_confirms" \
    "$file::test_off_tells_nobody_to_delete_the_records_of_a_name_that_nothing_confirms" \
    "$file::test_off_keeps_the_relays_certificate_when_its_name_was_recorded" \
    "$file::test_off_keeps_the_state_while_the_dns_cannot_be_read" \
    "$file::test_a_name_that_only_the_marker_confirmed_stays_confirmed_after_a_failed_off" \
    "$file::test_the_plan_and_the_closing_escape_a_recorded_name" || exit 1
finish_run
