#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared kit=none tools=pytest,python3.11
# covers: A Night Shift startup refusal leaves its reason in the scheduled run record.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6901 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source contracts dreamference ragon-rs scripts tests pyproject.toml
cd "$fixture/source"
run_pytest 1 --runxfail \
    tests/test_night_shift_migrate.py::test_a_scheduled_night_records_why_it_could_not_start
finish_run
