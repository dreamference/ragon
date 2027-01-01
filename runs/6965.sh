#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
if [[ $platform == darwin ]]; then platform=mac; fi
head=${RUN_HEAD:-unknown}
receipt() {
    local status=$? result=FAIL
    if [[ $status == 0 ]]; then result=PASS; else status=1; fi
    printf 'RUN-RESULT issue=6965 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$status"
}
trap receipt EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
RAGON_TEST_PWSH=${RAGON_TEST_PWSH:-$(command -v pwsh)}
export RAGON_TEST_PWSH
[[ -x $RAGON_TEST_PWSH ]]
"${RUN_PYTHON:-.venv/bin/python}" -m pytest -q \
    tests/test_install_node_ps1.py::test_the_installer_fit_proof_works_without_a_userprofile
