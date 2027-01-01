#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,ssh-keygen
# covers: cached, stale and incomplete release model files against the installer's disk preflight.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7007 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 4 tests/test_release_install.py::test_node_update_budgets_only_for_missing_default_model_downloads
finish_run
