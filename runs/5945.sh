#!/usr/bin/env bash
# est_minutes=2
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=PASS

(
    cd desktop/electron || exit 1
    [ -x node_modules/.bin/vitest ] || npm ci --ignore-scripts --no-audit --no-fund || exit 1
    npm test -- --maxWorkers=2 src/recall.test.ts
) || result=FAIL

printf 'RUN-RESULT issue=5945 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
