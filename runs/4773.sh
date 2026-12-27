#!/usr/bin/env bash
# est_minutes=3
set -eu
head=unknown
platform=$(uname -s)
receipt() {
  result=FAIL
  if [ "$1" -eq 0 ]; then result=PASS; fi
  printf 'RUN-RESULT issue=4773 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap 'receipt "$?"' EXIT
cd "$(dirname "$0")/../desktop/electron"
head=$(git rev-parse HEAD)
if [ ! -x node_modules/.bin/vitest ]; then
  ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --no-audit --no-fund
fi
npm test -- src/worktree.test.ts -t 'preserves work in a'
