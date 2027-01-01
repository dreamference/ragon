#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6881 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" \
    scripts/qa \
    tests/test_desktop_qa_release_tag.py |
    tar -xf - -C "$fixture/source"
prepare_run_python
cd "$fixture/source"
run_pytest 3 --noconftest \
    tests/test_desktop_qa_release_tag.py::test_macos_qa_alerts_when_all_installs_are_skipped \
    tests/test_desktop_qa_release_tag.py::test_empty_api_budget_does_not_hide_unrelated_install_failure
finish_run
