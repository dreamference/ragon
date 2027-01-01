#!/usr/bin/env bash
# A checkout with consecutive dots gets a repository name the node accepts.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7044 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_night_repo_slug_vectors.py::test_the_node_accepts_a_checkout_name_with_consecutive_dots
finish_run
