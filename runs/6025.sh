#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6025 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q "tests/test_support_bundle.py::test_redacted_json_log_with_lone_surrogate_is_encodable"
finish_run
