#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,pytest
# An adapter eval whose hold-out comparison is incomplete never recommends the adapter.
# No model, engine or container is started. Needs the development Python environment.
set -euo pipefail

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=6031 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

python -m pytest -q -rA --basetemp "$work/pytest" \
    tests/test_adapter_train_eval.py \
    tests/test_adapter_train_command.py \
    tests/test_adapter_train_run.py | tee "$work/pytest.log"

# A skipped, renamed or expected-to-fail test is no proof, nor is a parameter set that did not run.
while read -r wanted name; do
    passed=$(grep -Ec "^PASSED .*::$name(\[|$)" "$work/pytest.log" || true)
    if (( passed != wanted )); then echo "$name: $passed of $wanted passed"; exit 1; fi
done <<'NAMES'
4 test_stopped_holdout_cannot_recommend_adapter
2 test_arms_that_attempted_different_tasks_cannot_recommend_the_adapter
3 test_a_task_attempted_twice_makes_the_comparison_incomplete
2 test_a_win_counts_once_and_only_for_an_attempted_task
1 test_the_order_of_the_attempted_tasks_does_not_matter
4 test_an_incomplete_control_slice_cannot_recommend_the_adapter
1 test_a_complete_control_slice_leaves_the_recommendation
1 test_an_incomplete_eval_names_the_command_that_runs_it_again
1 test_write_config_keeps_the_eval_hosts_and_nothing_else_of_an_old_file
1 test_an_old_files_attempts_do_not_change_the_eval
1 test_all_checks_pass_and_one_report_is_written
NAMES
