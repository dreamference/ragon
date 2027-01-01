#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5387 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 11 \
    tests/test_node_serve_admin.py::test_windows_forced_command_avoids_a_bare_quoted_executable \
    tests/test_node_serve_admin.py::test_windows_authorize_writes_a_restricted_command_for_a_native_path \
    tests/test_node_serve_admin.py::test_windows_forced_command_rejects_unsafe_paths_and_arguments
finish_run
