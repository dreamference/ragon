#!/usr/bin/env bash
# est_minutes=1 needs=none
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
if (cd desktop/electron && npm test -- src/worktree.test.ts -t '#6183'); then
  result=PASS
  status=0
fi
printf 'RUN-RESULT issue=6183 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
