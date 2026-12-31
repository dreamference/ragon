#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,ssh-keygen
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5933 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 1 tests/test_release_install.py::test_pairing_does_not_depend_on_an_installer_config_edit
finish_run
