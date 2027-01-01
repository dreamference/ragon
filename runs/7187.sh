#!/usr/bin/env bash
# est_minutes=1 needs=none tools=python3.11,pytest,jq
# The outside check is red when the relay was forced and not used, and names a step that ends early.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7187}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7187 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
driver=tests/test_remote_acceptance_driver.py
python3 -m pytest -q \
    "$driver::test_a_forced_relay_that_carried_nothing_is_red" \
    "$driver::test_a_forced_relay_needs_the_proof_of_its_own_transfer" \
    "$driver::test_a_log_that_is_not_complete_yet_is_asked_for_again" \
    "$driver::test_a_forced_relay_that_carried_the_traffic_is_green" \
    "$driver::test_a_step_that_ends_without_a_fail_line_is_named" | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^12 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
