#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5781 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    case "$(uname -s)" in
        Linux) platform=linux ;;
        Darwin) platform=mac ;;
        *) exit 1 ;;
    esac
fi

fixture=$(mktemp -d)
(cd "$repo" && tar --exclude=node_modules --exclude=target -cf "$fixture/source.tar" desktop/ui desktop/electron desktop/shared ragon-rs/web ragon-rs/tests/fixtures)
tar -xf "$fixture/source.tar" -C "$fixture"
cd "$fixture/desktop/ui"
ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/AppChatNavigation.test.tsx -t '#5781'
