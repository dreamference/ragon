#!/bin/bash
# Run script for tracker #6286: an interrupted power cycle still switches the plug on.
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6286 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 4 "tests/test_node_power.py::test_an_interrupted_wait_still_switches_the_plug_on" \
    "tests/test_node_power.py::test_a_dropped_session_during_the_wait_still_switches_the_plug_on" \
    "tests/test_node_power.py::test_a_node_cannot_be_the_way_to_its_own_plug"
finish_run
