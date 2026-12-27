#!/usr/bin/env bash
# est_minutes=2
set -eu
cd "$(dirname "$0")/.."
platform=$(uname -s)
head=$(git rev-parse HEAD)
result=FAIL
trap 'printf "RUN-RESULT issue=4770 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"' EXIT
cd desktop/electron
if [[ ! -x node_modules/.bin/vitest ]]; then
  npm ci --ignore-scripts --no-audit --no-fund
fi
npm test -- src/git.test.ts src/worktree.test.ts -t '#4770'
result=PASS
