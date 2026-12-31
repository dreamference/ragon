#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared tools=pytest,python3.11,git
# covers: A best-of-N judge request that starts late waits only what the window has left.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6767 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts dreamference ragon-rs scripts tests pyproject.toml
cd "$fixture/source"
run_pytest 2 \
    tests/test_night_shift_best_of_n.py::test_second_judge_pair_clamps_timeout_to_remaining_window \
    tests/test_night_shift_best_of_n.py::test_the_server_judge_never_waits_past_the_window_and_always_gets_a_minute
finish_run
