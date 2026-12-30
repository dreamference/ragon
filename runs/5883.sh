#!/usr/bin/env bash
# est_minutes=1
# needs=none
set -u
issue=5883
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git -C "$(dirname "$0")" rev-parse HEAD 2>/dev/null) || head=unknown
result=FAIL
finish() {
  printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
  [[ "$result" == PASS ]] && exit 0
  exit 1
}
trap finish EXIT
cd "$(dirname "$0")/../desktop/ui" || exit 1
npm test -- src/reviewActions.test.tsx -t "#5883" || exit 1
result=PASS
