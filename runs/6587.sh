#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=platform-specific kit=none tools=bash,git,python3.11,pytest
# Proves the interrupted pairing case on an advertised node.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6587 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
cd "$RUN_REPO"
log="$RUN_EVIDENCE/6587-pytest.log"
"$RUN_PYTHON" -m pytest -q \
    'tests/test_node_pairing.py::test_a_killed_push_leaves_a_host_key_that_node_remove_reaches[--follow-primary-cli]' \
    2>&1 | tee "$log"
grep -Eq '^(=+ )?1 passed in ' "$log"
finish_run
