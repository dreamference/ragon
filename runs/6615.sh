#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6615 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 2 \
    tests/test_forge_three_nodes.py::test_a_forge_that_0_9_12_moved_is_handed_over_by_the_commands_every_refusal_names \
    tests/test_forge_three_nodes.py::test_no_other_paired_machine_is_told_to_hand_its_forge_over
finish_run
