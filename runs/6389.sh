#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: A primary backup reports the history under a custom CODEX_HOME that it does not hold, also on the timer.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6389 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_primary_backup.py::test_backup_includes_or_reports_custom_codex_home_history \
    tests/test_primary_backup.py::test_a_scheduled_backup_without_codex_home_still_reports_the_custom_history \
    tests/test_primary_backup.py::test_an_unreadable_custom_history_is_reported_and_does_not_fail_the_backup
finish_run
