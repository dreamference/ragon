#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -u
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
result=FAIL
if [[ -n ${RAGON_CARGO_WORKSPACE:-} ]] && (
    cd -- "$RAGON_CARGO_WORKSPACE" &&
    cargo test --release -p ragon-chat --test link -j "${CARGO_BUILD_JOBS:-2}" an_adapter_that_fails_to_start_is_started_once_it_answers
); then
    result=PASS
fi
printf 'RUN-RESULT issue=6131 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
