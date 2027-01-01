#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4576 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"

tests=tests/test_adapter_remove_withdraws.py
"$RUN_PYTHON" -m pytest -q --runxfail -p no:cacheprovider --basetemp "$fixture/tests" \
    "$tests::test_a_linked_cache_repository_is_reported_without_deleting_it" \
    "$tests::test_an_unwritable_installed_set_is_reported_and_removal_can_resume" \
    "$tests::test_files_that_cannot_be_deleted_are_named_and_the_next_run_finishes" \
    | tee "$RUN_EVIDENCE/regression.log"
grep -Eq '^9 passed' "$RUN_EVIDENCE/regression.log"
finish_run
