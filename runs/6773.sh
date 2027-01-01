#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: compressed rollouts are reported and stay in place; archived Signal threads move, come back and are listed as uncertain; a redirected archive folder is refused; a manifest without archived rollouts can still be undone.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6773 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 5 \
    tests/test_accounts_thread_move.py::test_admin_reports_an_uninspected_compressed_rollout \
    tests/test_accounts_thread_move.py::test_archived_signal_threads_move_or_are_listed_as_uncertain \
    tests/test_accounts_thread_move.py::test_move_refuses_a_redirected_archive_in_the_root \
    tests/test_accounts_thread_move.py::test_a_manifest_without_the_archived_rollouts_can_still_be_undone
finish_run
