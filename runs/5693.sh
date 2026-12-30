#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5693 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q "tests/test_docs_mac_code_search.py::test_code_search_qualifies_where_a_fresh_index_can_be_built"
finish_run
