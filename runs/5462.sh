#!/usr/bin/env bash
# Verify that an inline citation marker cannot hide a disallowed URL.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5462 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python pillow || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_ask_evals.py::test_inline_marker_does_not_hide_unfetched_forbidden_bare_url
finish_run
