#!/usr/bin/env bash
# est_minutes=2 needs=none tools=python3.11,pytest
# The public page asks every name server for the two CAA records: enable and renewal refuse without them.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7188}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7188 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
certificate=tests/test_remote_public_web_certificate.py
enable=tests/test_remote_public_web_enable.py
python3 -m pytest -q \
    tests/test_remote_public_web_dns.py::test_every_name_server_of_the_closest_domain_is_asked \
    tests/test_remote_public_web_dns.py::test_an_unsound_answer_with_the_right_records_is_refused \
    "$enable::test_enable_refuses_a_name_without_the_nodes_caa_record" \
    "$enable::test_a_refused_enable_of_a_page_that_is_on_sends_the_notice_once" \
    "$enable::test_enable_uses_the_answer_it_checked" \
    "$certificate::test_a_malformed_caa_value_is_not_the_right_one" \
    "$certificate::test_an_unsound_answer_does_not_move_the_good_time" \
    "$certificate::test_the_caa_records_are_what_stops_the_boxs_own_account" \
    "$certificate::test_a_renewal_uses_the_answer_it_checked" \
    "$certificate::test_an_interrupted_check_does_not_move_the_good_time" \
    "$certificate::test_a_check_beside_a_sent_notice_keeps_both" \
    "$certificate::test_a_fault_found_while_a_renewal_runs_is_kept" \
    "$certificate::test_a_fault_found_right_after_the_first_installation_is_kept" \
    "$certificate::test_the_first_state_keeps_the_time_of_the_good_look" \
    "$certificate::test_a_renewal_is_refused_while_the_caa_records_are_missing" \
    "$certificate::test_every_run_looks_at_the_caa_records_and_status_warns_at_once" \
    "$certificate::test_the_timers_run_sends_the_caa_notice_once_a_day" \
    "$certificate::test_an_unanswered_caa_check_raises_the_notice_once_a_day" \
    "$certificate::test_only_a_good_caa_check_moves_the_kept_time" \
    "$certificate::test_status_looks_at_the_caa_records_itself" | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^41 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
