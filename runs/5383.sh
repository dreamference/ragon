#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5383 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
command -v pwsh >/dev/null || command -v powershell >/dev/null
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_install_ps1.py::test_the_release_transition_key_is_held_during_verification_and_read \
    tests/test_install_ps1.py::test_the_installer_holds_the_transition_key_when_calling_the_verifier \
    | tee "$RUN_EVIDENCE/tests.log"
run_done=1
