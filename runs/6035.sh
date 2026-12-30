#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6035 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON}" -m pytest -q -o addopts= tests/test_host_root_helper.py::test_swap_append_preserves_unterminated_fstab_record |
    tee "$RUN_EVIDENCE/tests.log"
grep -Eq '^2 passed' "$RUN_EVIDENCE/tests.log"
finish_run
