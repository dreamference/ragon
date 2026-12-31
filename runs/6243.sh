#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=platform-specific kit=none tools=cargo
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6243 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
fixture=$(mktemp -d)
cp -R ragon-rs/skills ragon-rs/safegit "$fixture/"
name=preflight::tests::windows_preflight_accepts_explicit_exe_name
if ! cargo test -j "${RUN_CARGO_JOBS:-4}" --manifest-path "$fixture/skills/Cargo.toml" \
    --lib "$name" -- --exact >"$fixture/log" 2>&1; then
    tail -n 30 "$fixture/log"
    exit 1
fi
grep -Fxq "test $name ... ok" "$fixture/log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$fixture/log"
