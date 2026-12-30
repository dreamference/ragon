#!/usr/bin/env bash
# Verify that a local model download repairs metadata the speech boot check refuses.
# est_minutes=1
# needs=none
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
python=${PYTHON:-.venv/bin/python}
result=FAIL
rc=1
output=$("$python" -m pytest -q -p no:cacheprovider \
    tests/test_cli_sidecar_real_commands.py::test_whisper_fetch_repairs_nonempty_invalid_active_metadata 2>&1)
code=$?
printf '%s\n' "$output"
if [[ $code == 0 ]] && grep -Eq '^1 passed in ' <<<"$output"; then
    result=PASS
    rc=0
fi
printf 'RUN-RESULT issue=5460 result=%s platform=%s-%s head=%s needs=none\n' \
    "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$(uname -m)" "$(git rev-parse HEAD)"
exit "$rc"
