#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -eu
source "$(dirname "$0")/common.bash"
start_run 5841 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q \
    tests/test_desk_env.py::test_soffice_accepts_local_operands_with_colon_and_leading_dash \
    tests/test_desk_env.py::test_soffice_rejects_non_conversion_arguments
finish_run
