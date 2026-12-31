#!/usr/bin/env bash
# Tracker #6853: an interrupted restore puts the data, the settings and the running forge back, and the scratch
# folders of a killed run go after a day. systemd and docker are stand-ins in a temporary home; the sets are real.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6853 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 9 \
    tests/test_forge_restore.py::test_a_restore_that_is_interrupted_puts_the_node_back \
    tests/test_forge_restore.py::test_a_restore_that_is_interrupted_while_it_waits_starts_nothing \
    tests/test_forge_backup.py::test_the_scratch_folders_of_a_killed_run_go_after_a_day
finish_run
