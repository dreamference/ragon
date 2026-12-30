#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -u
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
result=FAIL
if node "$root/ragon-rs/web/tests/phone_page.mjs" "$root/ragon-rs/web/static/phone.js"; then
    result=PASS
fi
printf 'RUN-RESULT issue=6081 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
