#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# The pytest fixtures give each case a temporary home, dataset, runtime and Docker stand-in.
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)}
issue_number=${1:-4872}
export RUN_ISSUE=${RUN_ISSUE:-$issue_number}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-"${TMPDIR:-/tmp}/ragon-run-$RUN_ISSUE-evidence"}
source "$RUN_REPO/runs/common.bash"
start_run "$issue_number" 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

fail() { exit 1; }
cd "$RUN_REPO" || fail
set -- tests/test_swe_bench.py::test_a_failed_pull_is_tried_again_on_resume \
    tests/test_swe_bench.py::test_the_report_counts_add_up_and_says_what_the_number_is_not \
    tests/test_swe_bench_coverage_command.py::test_an_explicit_empty_instance_list_is_a_usage_error \
    tests/test_swe_bench_coverage_instance_run.py \
    tests/test_swe_bench_coverage_runner.py \
    tests/test_swe_bench_night_script.py::test_a_round_with_failed_setup_resumes_with_a_bound_and_finishes_the_night \
    tests/test_swe_bench_night_script.py::test_best_of_resumes_the_same_incomplete_attempt_before_running_the_next \
    tests/test_swe_bench_night_script.py::test_best_of_stops_after_two_resumes_if_a_round_is_still_incomplete \
    tests/test_swe_bench_night_script.py::test_an_incomplete_regrade_still_writes_all_night_reports
"${PYTHON:-python3}" -m pytest -q "$@" || fail
finish_run
