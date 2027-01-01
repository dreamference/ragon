#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5874 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fi
if [ ! -x "$repo/desktop/ui/node_modules/.bin/vitest" ]; then
    fixture=$(mktemp -d)
    tar -C "$repo" --exclude=node_modules -cf "$fixture/source.tar" desktop ragon-rs/vectors ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
    tar -xf "$fixture/source.tar" -C "$fixture"
    repo=$fixture
    (cd "$repo/desktop/ui" && ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund)
fi
cd "$repo/desktop/ui"
./node_modules/.bin/vitest run src/appRevertTurn.test.tsx -t "undo confirmation follows the selected Desktop language"
