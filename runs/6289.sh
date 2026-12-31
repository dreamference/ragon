#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: move-threads keeps index lines that hold U+2028, U+2029 or U+0085 whole.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6289 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_accounts_thread_move.py::test_move_preserves_unicode_line_separators_in_index_files \
    tests/test_accounts_thread_move.py::test_restore_accepts_legacy_unicode_index_counts
finish_run
