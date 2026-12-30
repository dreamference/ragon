#!/usr/bin/env bash
# est_minutes=3
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=PASS

check() (
    cd "$1" || exit 1
    shift
    [ -x node_modules/.bin/vitest ] || npm ci --ignore-scripts --no-audit --no-fund || exit 1
    npm test -- --maxWorkers=2 "$@"
)
check desktop/electron src/environments.test.ts || result=FAIL
check desktop/ui src/BottomPanel.test.tsx || result=FAIL

printf 'RUN-RESULT issue=5941 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
