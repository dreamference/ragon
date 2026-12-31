#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=pytest,python3.11,git
# covers: A Night Shift migration retried while a run wraps up past the window tries again in a minute, not the next day.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6766 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source contracts dreamference ragon-rs scripts tests pyproject.toml
cd "$fixture/source"
run_pytest 3 \
    tests/test_night_shift_migrate.py::test_retry_during_post_window_wrapup_polls_in_one_minute_not_next_day \
    tests/test_night_shift_migrate.py::test_retry_outside_the_wrapup_waits_for_the_next_window_end
finish_run
