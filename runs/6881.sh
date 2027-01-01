#!/bin/bash
# est_minutes=1 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
python="${PYTHON:-.venv/bin/python}"
[ -x "$python" ] || python=python3
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="$(git rev-parse --verify HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
"$python" -m pytest -q -p no:cacheprovider \
    tests/test_desktop_qa_release_tag.py::test_macos_qa_alerts_when_all_installs_are_skipped \
    tests/test_desktop_qa_release_tag.py::test_empty_api_budget_does_not_hide_unrelated_install_failure || result=FAIL
echo "RUN-RESULT issue=6881 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
