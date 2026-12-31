#!/usr/bin/env bash
# est_minutes=2 needs=none
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD 2>/dev/null || echo unknown)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
# vitest exits 0 when no test matches the name, so the count of passed tests is checked too.
out=$(cd desktop/ui && { [ -d node_modules ] || npm ci >&2; } && { [ -d ../electron/node_modules ] || (cd ../electron && npm ci >&2); } && NO_COLOR=1 npm test -- src/appWorktrees.test.tsx -t '#6186' 2>&1) && ran=1 || ran=0
printf '%s\n' "$out"
if [ "$ran" = 1 ] && grep -Eq '^ *Tests +1 passed' <<<"$out"; then
  result=PASS
  status=0
fi
printf 'RUN-RESULT issue=6186 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
