#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared tools=node,npm
set -eu
cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
result=FAIL
trap 'printf "RUN-RESULT issue=6443 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"; [ "$result" = PASS ] || exit 1' EXIT
cd desktop/ui
[ -x node_modules/.bin/vitest ] || npm ci --ignore-scripts --no-audit --no-fund
node_modules/.bin/vitest run src/admin/pages/usage src/i18n/check.test.ts
result=PASS
