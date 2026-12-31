#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: move-threads --restore writes nothing over a home or root used since the move.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6295 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 8 \
    tests/test_accounts_thread_move.py::test_restore_refuses_without_writing_when_home_or_root_changed_since_move \
    tests/test_accounts_thread_move.py::test_a_stopped_restore_and_a_record_without_after_can_still_be_restored \
    tests/test_accounts_thread_move.py::test_restore_preserves_same_count_edits \
    tests/test_accounts_thread_move.py::test_restore_refuses_second_restore_while_first_is_writing
finish_run
