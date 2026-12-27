#!/usr/bin/env bash
# est_minutes=3
# The answer scorer of the cheaper draft steps (tracker #4877): its rule, program checks, judges' files and verdict,
# on recorded answers with planted changes. No box, no model and no tokenizer download.
# PYTHON names an interpreter with Ragon's test dependencies.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
python=${PYTHON:-python3}
expected=122
result=FAIL
out=$(mktemp) || exit 1
trap 'rm -f "$out"' EXIT

"$python" -m pytest -q -p no:cacheprovider tests/test_draft_answers.py > "$out" 2>&1
code=$?
tail -n 15 "$out" | cut -c1-240
# Every test passed, and none was skipped or lost.
if [ "$code" -eq 0 ] && grep -qE "^$expected passed in " "$out"; then
    result=PASS
fi

head=$(git rev-parse HEAD) || result=FAIL
printf 'RUN-RESULT issue=4877 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "${head:-none}"
[ "$result" = PASS ]
