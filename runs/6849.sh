#!/usr/bin/env bash
# est_minutes=5 needs=none
# Bug #6849: the tests make their own fixtures in temporary folders; no person is involved.
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
out=$(cargo test --manifest-path "$root/ragon-rs/automations/Cargo.toml" --lib trash_tests -j 6 2>&1); status=$?
printf '%s\n' "$out" | tail -n 20
# cargo also exits 0 when the filter matches nothing: the test's own line must be there.
if [ "$status" -eq 0 ] && printf '%s\n' "$out" | grep -q '^test engine::trash_tests::.* ok$'; then result=PASS; code=0; else result=FAIL; code=1; fi
echo "RUN-RESULT issue=6849 result=$result platform=$platform head=$head needs=none"
exit $code
