#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared tools=npm
# #6639: the packaged app's --version names the release it was packaged as, as About does.
set -u

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
platform=${RUN_PLATFORM:-linux}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture"; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6639 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

# A copy, so that the install leaves the checkout as it was.
fixture=$(mktemp -d)
mkdir -p "$fixture/desktop" || exit 1
tar -C "$repo/desktop" --exclude=node_modules -cf - electron | tar -C "$fixture/desktop" -xf - || exit 1
cd "$fixture/desktop/electron" || exit 1
ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --no-audit --no-fund > "$fixture/install.log" 2>&1 ||
    { tail -n 25 "$fixture/install.log"; exit 1; }
npm test -- src/version.test.ts > "$fixture/test.log" 2>&1
rc=$?
tail -n 15 "$fixture/test.log"
exit "$rc"
