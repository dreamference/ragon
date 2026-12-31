#!/usr/bin/env bash
# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6594 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source dreamference scripts tests pyproject.toml || exit 1
cd "$fixture/source"
run_pytest 2 \
    tests/test_advisor_stage_hello.py::test_a_reply_in_small_pieces_does_not_go_on_after_the_limit \
    'tests/test_advisor_stage_hello.py::test_a_slow_live_address_is_not_given_up_while_the_exchange_fits_the_limit[refuses]'
finish_run
