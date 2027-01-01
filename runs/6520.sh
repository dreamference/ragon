#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared
# The sign-in page names the wait of a sign-in limit; the real page script is driven.
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6520 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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

# The source may be read-only: install and run in a copy that is thrown away.
fixture=$(mktemp -d)
(cd "$repo" && tar --exclude=node_modules --exclude=target -cf - \
    desktop ragon-rs/web ragon-rs/tests/fixtures) > "$fixture/source.tar"
tar -xf "$fixture/source.tar" -C "$fixture"
chmod -R u+w "$fixture/desktop" "$fixture/ragon-rs"
export ELECTRON_SKIP_BINARY_DOWNLOAD=1
(cd "$fixture/desktop/electron" && npm ci --ignore-scripts --no-audit --no-fund)
(cd "$fixture/desktop/ui" && npm ci --ignore-scripts --no-audit --no-fund)
(cd "$fixture/desktop/ui" && npx vitest run src/admin/accessSignin.test.ts src/admin/accessLocale.test.ts)
