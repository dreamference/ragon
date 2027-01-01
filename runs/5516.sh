#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=git,python3.11
# covers: A node paired by its primary's DNS name reaches it by that name when nothing is announced.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5516 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
pairing=tests/test_secondary_pairing.py
run_pytest 10 \
    "$pairing::test_a_node_paired_by_a_dns_name_reaches_its_primary_by_it" \
    "$pairing::test_a_name_typed_with_the_doors_port_leads_to_the_model_port" \
    "$pairing::test_an_address_or_a_name_of_the_home_network_is_not_kept" \
    "$pairing::test_an_authority_the_admin_did_not_approve_is_not_pinned" \
    "$pairing::test_an_authority_pinned_before_is_not_replaced"
finish_run
