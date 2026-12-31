#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,openssl,docker
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6632 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_primary_backup.py::test_folders_backup_round_trips_with_python_311_tar_stream_options \
    tests/test_primary_backup.py::test_the_documented_steps_on_a_fresh_machine
finish_run
