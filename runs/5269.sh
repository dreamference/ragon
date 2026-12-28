#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5269 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts dreamference ragon-rs release scripts tests pyproject.toml setup.py
cd "$fixture/source"
prepare_run_python
run_pytest 3 tests/test_node_prepare.py::test_sudo_prepare_uses_installing_users_airgap_setting
finish_run
