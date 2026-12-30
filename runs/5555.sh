#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5555 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, dreamference.cli' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
cd "$RUN_REPO"
run_pytest 5 \
    tests/test_egress_audit.py::test_json_help_lists_every_supported_session_suffix \
    tests/test_egress_audit.py::test_json_suffixes_are_documented \
    tests/test_admin_reference.py::test_docs_admin_reference_matches_the_cli \
    tests/test_admin_ask_reference.py::test_the_committed_reference_is_the_generated_one
finish_run
