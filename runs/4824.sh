#!/usr/bin/env bash
# est_minutes=1
# A second OpenHands launch leaves the live session alone. The fixture is a stateful Docker daemon
# inside the tests: the real one is never asked, since a live session may be on it.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
python=python3
[[ -x .venv/bin/python ]] && python=.venv/bin/python
result=FAIL
if "$python" -m pytest -q tests/test_openhands_runner.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=4824 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
