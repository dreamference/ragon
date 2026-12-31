#!/usr/bin/env bash
# Tracker #6850: a forge that already runs on a restored backup is named the forge when a later step fails, not a
# failed restore. systemd and docker are stand-ins in a temporary home; the backup set and its restore are real.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6850 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 4 \
    tests/test_forge_restore.py::test_a_restored_forge_that_runs_is_the_forge_whatever_fails_after_its_start \
    tests/test_forge_restore.py::test_a_forge_switched_off_while_it_is_restored_is_not_called_the_forge
finish_run
