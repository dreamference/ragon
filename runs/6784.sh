#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: a failed start of the advisor reads only the end of a long log, whatever else uses memory.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6784 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_advisor_real.py::test_a_dead_start_reads_only_the_end_of_a_long_log \
    tests/test_advisor_real.py::test_memory_of_another_part_of_the_process_is_no_read_of_the_log
finish_run
