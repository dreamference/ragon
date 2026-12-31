#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=shared tools=java
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [[ $rc == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=6068 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $rc != 0 ]]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d "${RUN_WORK_DIR:-${TMPDIR:-/tmp}}/ragon-6068.XXXXXXXX")
tar --exclude=.gradle --exclude=build -C "$repo" -cf - ide/jetbrains ragon-rs/web | tar -xf - -C "$fixture"
cd "$fixture/ide/jetbrains"
./gradlew --no-daemon --max-workers=2 :core:test --tests \
    'ai.dreamference.ragon.ide.JsonEdgeTest.aNonHexUnicodeEscapeIsRefusedAsJsonException'
