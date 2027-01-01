#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6351 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO" || exit 1
"$RUN_PYTHON" -m pytest -q tests/test_jetbrains_offline_install.py -k 'lock_left_by_a_killed_run or retry_restores_the_stranded_plugin or live_installer_keeps_the_lock' > "$RUN_EVIDENCE/pytest.log" 2>&1 || exit 1
finish_run
