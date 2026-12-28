#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# covers: node run and node fetch acknowledge a result only after all of it arrived, and count the files that were really written.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4746 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 6 tests/test_node.py::test_fetch_acknowledges_only_complete_results \
    tests/test_node.py::test_received_file_count_uses_final_extracted_names
finish_run
