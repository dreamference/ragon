#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared tools=cargo
# Exercise node uninstall with a install record for the advisor binary.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd -P)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
finish() {
    printf 'RUN-RESULT issue=6211 result=%s platform=linux head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
[[ $(uname -s) == Linux ]]
cd "${RAGON_TEST_WORKSPACE:-$HOME/.cache/dreamference/ragon-codex/src/codex-rs}"
cargo test --release -p ragon-launcher --lib uninstall_node_removes_recorded_advisor_binary_on_spark -- --quiet
result=PASS
