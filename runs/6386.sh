#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: Disk-pressure pruning keeps the newest whole local backup and a dump in progress.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6386 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 6 \
    tests/test_forge_backup.py::test_disk_pruning_preserves_latest_backup_and_active_dump \
    tests/test_forge_backup.py::test_a_staged_dump_nobody_writes_any_more_is_still_pruned \
    tests/test_forge_backup.py::test_direct_take_preserves_its_files_during_disk_pressure \
    tests/test_forge_backup_target.py::test_a_low_disk_never_takes_the_newest_backup_apart
finish_run
