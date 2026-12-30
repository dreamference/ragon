#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -u
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
result=FAIL
if [[ -n ${RAGON_CARGO_WORKSPACE:-} ]] && (
    cd -- "$RAGON_CARGO_WORKSPACE" &&
    cargo test --release -p ragon-launcher --test auth_commands -j "${CARGO_BUILD_JOBS:-2}" pair_telegram_on_unwritable_supervised_node_dir_does_not_silently_drop_missing_bridge_primary
); then
    result=PASS
fi
printf 'RUN-RESULT issue=6129 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$head"
[[ $result == PASS ]]
