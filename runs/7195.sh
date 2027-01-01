#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7195 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(git -C "$RUN_REPO" rev-parse --verify HEAD) == "$RUN_HEAD" ]] || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 2 --runxfail \
    tests/test_self_test_runs.py::test_an_expired_pending_run_leaves_an_unowned_empty_folder \
    tests/test_self_test_runs.py::test_a_start_accepts_a_legacy_record_without_claiming_its_folders || exit 1
finish_run
