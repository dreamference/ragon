#!/usr/bin/env bash
# est_minutes=10
# needs=none
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$root/ragon-rs/supervisor" || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
if cargo test --lib -- telemetry_export::tests::an_exporter_that_cannot_be_started; then
    result=PASS
    rc=0
else
    result=FAIL
    rc=1
fi
printf 'RUN-RESULT issue=1405 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
