#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: A forge restore asked for with check=false is refused and not reported as a passed check.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6390 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 \
    tests/test_forge_backup.py::test_forge_restore_requires_check_true_at_the_command_boundary
finish_run
