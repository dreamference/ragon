#!/usr/bin/env bash
# Run script of #4972 (Python suites on Windows and build hosts): the package's own test files, with no
# person involved. PYTHON names another interpreter; the default is the checkout's .venv.
# est_minutes=5
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
PY=${PYTHON:-.venv/bin/python}
[ -x "$PY" ] || PY=$(command -v python3)
result=FAIL rc=1
if "$PY" -m pytest -q -p no:cacheprovider \
    tests/test_router_proof.py \
    tests/test_sidecar_conformance_allowance.py \
    tests/test_firefox_extension_idle.py::test_only_a_snap_launcher_that_cannot_start_skips \
    tests/test_docs_commands_executed.py \
    tests/test_conftest_guards.py \
    tests/test_ci_path_selection.py \
    tests/test_release_check_suites.py \
    tests/test_required_ci_jobs.py \
    tests/test_as_team.py; then
    result=PASS rc=0
fi
echo "RUN-RESULT issue=4972 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m) head=$(git rev-parse HEAD) needs=none"
exit "$rc"
