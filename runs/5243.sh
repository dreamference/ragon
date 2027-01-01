#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none
# Two tests set up local stand-in stages (a chain of three with its gate, and a pair) whose records come late.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
if [[ -n ${RUN_HEAD:-} && $head != "$RUN_HEAD" ]]; then
    printf 'RUN-RESULT issue=5243 result=FAIL platform=%s head=%s needs=none\n' "$platform" "$head"
    exit 1
fi
python=${RUN_PYTHON:-${PYTHON:-.venv/bin/python}}
if [[ ! -x "$python" ]]; then
    python=$(command -v "$python" || command -v python3)
fi

out=$("$python" -m pytest -q -p no:cacheprovider \
    tests/test_advisor_answer_gate.py::test_slow_stand_in_machines_still_give_the_120_answers \
    tests/test_advisor_8bit_weights.py::test_a_pair_of_slow_stand_in_machines_answers 2>&1)
code=$?
printf '%s\n' "$out"
result=FAIL
rc=1
if [[ "$code" == 0 ]] && grep -Eq '^2 passed in ' <<<"$out"; then
    result=PASS
    rc=0
fi
printf 'RUN-RESULT issue=5243 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$platform" "$head"
exit "$rc"
