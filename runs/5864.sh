#!/usr/bin/env bash
# est_minutes=1 needs=none
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD)
result=FAIL
finish() {
    printf 'RUN-RESULT issue=5864 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$platform" "$head"
    [[ "$result" == PASS ]] || exit 1
}
trap finish EXIT

[[ "$platform" == linux ]]
python=${PYTHON:-python3}
if [[ -z "${PYTHON:-}" && -x .venv/bin/python ]]; then
    python=.venv/bin/python
fi
"$python" -m pytest -q -o addopts= --runxfail \
    'tests/test_amd_linux_release_check.py::test_a_signal_at_any_stage_leaves_nothing_behind[preflight-HUP-group]'
result=PASS
