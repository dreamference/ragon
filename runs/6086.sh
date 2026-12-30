#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none
set -u
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
result=FAIL
if [[ -n ${RAGON_CARGO_WORKSPACE:-} ]] && (
    cd -- "$RAGON_CARGO_WORKSPACE" &&
    cargo test --release -p ragon-web-server --lib -j "${CARGO_BUILD_JOBS:-2}" linux_web_start_fails_when_service_never_becomes_ready
); then
    result=PASS
fi
printf 'RUN-RESULT issue=6086 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
