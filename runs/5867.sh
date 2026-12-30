#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5867 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d)
tar --exclude=node_modules --exclude=dist -C "$repo" -cf "$fixture/source.tar" desktop ragon-rs/web ragon-rs/tests/fixtures
tar -xf "$fixture/source.tar" -C "$fixture"
cd "$fixture/desktop/ui"
npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/AppWorkCards.test.tsx -t failed_file_change_is_not_presented_as_applied
