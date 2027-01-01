#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
# The committed Admin reference lists every command of the real parser, `node sso lift-suspension` included.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4630 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, dreamference.cli' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_admin_ask_reference.py::test_the_committed_reference_is_the_generated_one \
    tests/test_admin_ask_reference.py::test_every_cli_command_path_is_in_the_reference
finish_run
