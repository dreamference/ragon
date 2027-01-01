#!/bin/bash
# est_minutes=3 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
python="${PYTHON:-.venv/bin/python}"
[ -x "$python" ] || python=python3
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="$(git rev-parse --verify HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
"$python" -m pytest -q -p no:cacheprovider \
    tests/test_install_ps1.py::test_every_windows_powershell_test_is_invoked_in_ci \
    tests/test_install_ps1.py::test_windows_desktop_job_installs_the_shipped_setup_via_install_ps1 || result=FAIL
echo "RUN-RESULT issue=6880 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
