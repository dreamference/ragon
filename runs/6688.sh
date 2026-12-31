#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6688 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 4 \
    tests/test_forge_backup_target.py::test_a_full_destination_makes_room_for_the_new_set \
    tests/test_forge_backup_target.py::test_the_newest_set_stays_until_the_new_one_is_in_place
finish_run
