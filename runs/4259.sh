#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=shared kit=none
# covers: Two-state listener agreement, DNS confirmation, and retention for another attempt.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4259 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux || exit 1
printf '%s\n' 'Not shown: a live listener, relay and DNS name (#5016).'
copy_source dreamference tests conftest.py pyproject.toml ragon-rs/remote-node/tests/fixtures
cd "$fixture/source"
run_pytest 3 \
    'tests/test_remote_hooks_closure.py::test_status_does_not_say_off_while_the_switch_does_not[open]' \
    'tests/test_remote_hooks_closure.py::test_a_retry_after_a_failed_off_still_asks_the_box[open-box]' \
    tests/test_remote_hooks_closure.py::test_off_is_not_done_while_the_switchs_name_has_dns_records || exit 1
finish_run
