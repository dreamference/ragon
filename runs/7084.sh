#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared tools=git,bash,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7084 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
log="$RUN_EVIDENCE/worktree-cleanup.log"
"$RUN_PYTHON" -m pytest -q -p no:cacheprovider \
    tests/test_node.py::test_a_finished_job_names_its_worktree_when_cleanup_fails | tee "$log"
grep -Eq '^1 passed in ' "$log"
finish_run
