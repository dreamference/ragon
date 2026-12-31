#!/bin/bash
# Run script for tracker #6286: an interrupted power cycle still switches the plug on.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6286 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 10 "tests/test_node_power.py::test_an_interrupted_wait_still_switches_the_plug_on" \
    "tests/test_node_power.py::test_a_dropped_session_during_the_wait_still_switches_the_plug_on" \
    "tests/test_node_power.py::test_a_node_cannot_be_the_way_to_its_own_plug" \
    "tests/test_node_power.py::test_a_saved_way_through_the_node_itself_cuts_nothing" \
    "tests/test_node_power.py::test_a_second_ctrl_c_does_not_stop_the_restore" \
    "tests/test_node_power.py::test_a_second_power_cycle_of_the_same_plug_is_refused_while_one_runs" \
    "tests/test_node_power.py::test_the_node_under_another_name_cannot_be_the_way_to_its_own_plug" \
    "tests/test_node_power.py::test_one_relay_under_two_spellings_is_cycled_once"
finish_run
