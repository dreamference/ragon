#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,dpkg-deb
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5628 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_release_install.py::test_client_app_probe_failure_is_reported \
    tests/test_release_install.py::test_no_app_leaves_the_linux_app_out
finish_run
