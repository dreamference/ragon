#!/usr/bin/env bash
# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6593 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source dreamference scripts tests pyproject.toml || exit 1
cd "$fixture/source"
run_pytest 2 \
    tests/test_codex_test_runner.py::test_ensure_nextest_handles_stamp_unsupported_target_network_error_and_valid_archive \
    tests/test_codex_test_runner.py::test_codex_test_runner_ensure_nextest_refuses_a_member_without_file_content
finish_run
