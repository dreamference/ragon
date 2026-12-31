#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5801
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5801 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source conftest.py dreamference tests
cd "$fixture/source"
prepare_run_python tzlocal
run_pytest 1 tests/test_account_usage_counters.py::test_admin_usage_life_cycle_populates_daily_peaks

finish_run
