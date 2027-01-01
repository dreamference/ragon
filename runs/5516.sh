#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=git,python3.11
# covers: A node paired by its primary's DNS name reaches it by that name when nothing is announced.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5516 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
pairing=tests/test_secondary_pairing.py
run_pytest 24 \
    "$pairing::test_a_node_paired_by_a_dns_name_reaches_its_primary_by_it" \
    "$pairing::test_a_name_typed_with_the_doors_port_leads_to_the_model_port" \
    "$pairing::test_an_address_or_a_name_of_the_home_network_is_not_kept" \
    "$pairing::test_an_authority_the_admin_did_not_approve_is_not_pinned" \
    "$pairing::test_an_authority_pinned_before_is_not_replaced" \
    "$pairing::test_the_name_goes_with_the_authority_it_was_kept_for" \
    "$pairing::test_the_name_is_kept_only_beside_the_authority_that_is_pinned_then" \
    "$pairing::test_the_authority_kept_is_the_one_the_request_was_checked_against" \
    "$pairing::test_a_name_that_could_not_be_saved_is_said_and_saved_by_the_next_run" \
    tests/test_primary_door.py::test_a_new_pin_does_not_take_over_what_the_old_one_proved \
    tests/test_cluster_role.py::test_the_archive_is_named_when_only_the_end_of_the_join_is_missing
finish_run
