#!/usr/bin/env bash
# est_minutes=3
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
python=${PYTHON:-python3}
if [[ -z ${PYTHON:-} && -x .venv/bin/python ]]; then
    python=.venv/bin/python
fi
result=FAIL
if "$python" -m pytest -q tests/test_site_assistant.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=4544 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
