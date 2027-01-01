#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6965 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
cd "$RUN_REPO"
RUN_PYTHON=${RUN_PYTHON:-.venv/bin/python}
RAGON_TEST_PWSH=${RAGON_TEST_PWSH:-$(command -v pwsh)}
export RAGON_TEST_PWSH
[[ -x $RAGON_TEST_PWSH ]]
command -v ssh-keygen >/dev/null
run_pytest 1 tests/test_install_node_ps1.py::test_the_installer_fit_proof_works_without_a_userprofile
finish_run
