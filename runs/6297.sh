#!/bin/bash
# Run script for tracker #6297: promote finds the primary's backup behind newer member backups.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6297 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 "tests/test_node_emergency.py::test_promote_finds_the_primary_backup_behind_ten_member_backups"
finish_run
