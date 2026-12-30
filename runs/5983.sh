#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5983 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q tests/test_node_monitor_status.py::test_monitor_status_fails_closed_without_descriptor_traversal
finish_run
