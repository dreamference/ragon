#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6588 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 2 tests/test_forge_disk.py::test_linux_device_fixture_skips_on_windows \
    tests/test_forge_disk.py::test_two_partitions_of_one_disk_are_one_disk
finish_run
