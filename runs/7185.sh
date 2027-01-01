#!/usr/bin/env bash
# est_minutes=1 needs=none tools=python3.11,pytest,jq
# The daily outside check names a job GitHub never started, and goes through the relay once a week.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7185}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7185 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
driver=tests/test_remote_acceptance_driver.py
python3 -m pytest -q \
    "$driver::test_a_job_github_never_started_is_named_with_githubs_reason" \
    "$driver::test_a_run_without_githubs_own_note_is_not_called_never_started" \
    "$driver::test_what_the_log_says_comes_before_what_the_jobs_lack" \
    "$driver::test_the_daily_service_forces_the_relay_on_one_day_of_the_week" \
    "$driver::test_a_failed_check_is_reported_with_its_line" | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^13 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
