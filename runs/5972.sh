#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5972 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_forge_repositories.py::test_retried_import_pushes_only_refs_from_the_current_source
finish_run
