#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# covers: advisor rig readiness, sampling, lease expiry and recovery after a stage stops.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5027 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python 'tokenizers==0.23.3' pytest-xdist
cd "$RUN_REPO"
spark=tests/test_advisor_quality_spark.py
run_pytest 22 -n 6 \
    "$spark::test_an_exited_process_is_no_process_of_the_rig" \
    "$spark::test_one_hold_gives_every_answer_and_the_night_reads_them" \
    "$spark::test_every_answer_is_here_before_the_next_one_ends" \
    "$spark::test_a_box_that_waits_for_its_memory_is_not_silent" \
    "$spark::test_a_holder_killed_whole_is_recovered_by_the_box" \
    "$spark::test_a_holder_killed_while_the_server_stops_or_starts" \
    "$spark::test_a_lost_stage_1_ends_the_hold_and_the_next_one_goes_on" \
    "$spark::test_holds_that_end_with_a_long_question_are_no_failures" \
    "$spark::test_a_box_without_a_model_server_is_left_without_one" \
    tests/test_advisor_drafts.py::test_a_pair_with_drafts_on_one_half_only_does_not_answer_and_says_why \
    tests/test_advisor_quality_controls.py::test_windows_lanes_expire_during_order_transfer \
    'tests/test_advisor_real.py::test_an_answer_being_computed_is_stopped_before_the_command_returns[unpair-False]' \
    tests/test_rv4_probe.py::test_stop_client_itself_dies \
    tests/test_rv4_probe.py::test_a_reading_refused_by_a_busy_lane_does_not_bar_the_verdict \
    'tests/test_advisor_answer_gate.py::test_the_reference_is_not_its_own_proof[hard link-asking]' \
    'tests/test_advisor_answer_gate.py::test_the_reference_is_not_its_own_proof[copy-asking]'
finish_run
