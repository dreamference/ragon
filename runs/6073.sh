#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [[ $rc == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=6073 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $rc != 0 ]]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d)
tar --exclude=node_modules --exclude=dist -C "$repo" -cf - \
    desktop ide/vscode ragon-rs/web | tar -xf - -C "$fixture"
cd "$fixture/ide/vscode"
npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/extension.test.ts -t '#6073'
