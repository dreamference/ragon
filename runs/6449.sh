#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail

root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || printf unknown)}
case $(uname -s) in
    Darwin) platform=mac ;;
    Linux) platform=linux ;;
    *) platform=windows ;;
esac
platform=${RUN_PLATFORM:-$platform}
result=FAIL
trap 'printf "RUN-RESULT issue=6449 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"; [[ $result == PASS ]] || exit 1' EXIT

cd "$root/desktop/electron"
if [[ ! -x node_modules/.bin/vitest ]]; then
    ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund
fi
npm test -- src/git.test.ts -t discard_refuses_a_tracked_case_alias
result=PASS
