#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6618 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q --runxfail -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_forge_backup.py::test_manual_backup_fails_loudly_when_node_is_not_active_record \
    tests/test_forge_backup.py::test_a_mirror_node_takes_no_scheduled_backup
finish_run
