#!/usr/bin/env bash
# est_minutes=3
# Run against the candidate launcher (RAGON_REAL_BIN or ragon on PATH).
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=unknown
receipt() {
    rc=$?
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=4582 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT
platform=$(node -p 'process.platform')
cd desktop/electron
if [ ! -x node_modules/.bin/vitest ]; then
    ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --no-audit --no-fund
fi
RAGON_REQUIRE_REAL=1 npm test -- src/browser-servers.real.test.ts
