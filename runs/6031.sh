#!/usr/bin/env bash
# est_minutes=2
# An adapter eval whose hold-out comparison is incomplete never recommends the adapter.
# No model, engine or container is started. Needs the development Python environment.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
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
    tests/test_adapter_train_eval.py | tee "$work/pytest.log"

# A skipped, renamed or expected-to-fail test is no proof.
for name in \
    test_stopped_holdout_cannot_recommend_adapter \
    test_arms_that_attempted_different_tasks_cannot_recommend_the_adapter \
    test_all_checks_pass_and_one_report_is_written; do
    grep -Eq "^PASSED .*::$name(\[|$)" "$work/pytest.log" || { echo "did not pass: $name"; exit 1; }
done
