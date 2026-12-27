#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=4582 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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
if [ -n "${RUN_KIT:-}" ]; then
    for launcher in "$RUN_KIT/bin/ragon" "$RUN_KIT/ragon" "$RUN_KIT"; do
        if [ -f "$launcher" ] && [ -x "$launcher" ]; then
            export RAGON_REAL_BIN="$launcher"
            break
        fi
    done
    : "${RAGON_REAL_BIN:?no candidate launcher in RUN_KIT}"
fi

# The planner's source archive is read-only. Install and run Vitest in a disposable copy.
fixture=$(mktemp -d)
mkdir "$fixture/desktop"
(cd "$repo/desktop" && tar --exclude=node_modules -cf - electron shared ui) > "$fixture/desktop.tar"
tar -xf "$fixture/desktop.tar" -C "$fixture/desktop"
chmod -R u+w "$fixture/desktop"
cd "$fixture/desktop/electron"
ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --no-audit --no-fund
RAGON_REQUIRE_REAL=1 npm test -- src/browser-servers.real.test.ts
