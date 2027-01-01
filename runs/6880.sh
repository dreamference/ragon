#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=platform-specific kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6880 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" \
    .github/workflows \
    install.ps1 \
    tests/windows \
    tests/test_install_ps1.py |
    tar -xf - -C "$fixture/source"
prepare_run_python
cd "$fixture/source"
run_pytest 2 --noconftest \
    tests/test_install_ps1.py::test_every_windows_powershell_test_is_invoked_in_ci \
    tests/test_install_ps1.py::test_windows_desktop_job_installs_the_shipped_setup_via_install_ps1
finish_run
