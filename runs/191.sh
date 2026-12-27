#!/usr/bin/env bash
# est_minutes=6
# Partial N-D2 proof: persistent repair ledger and service-manager fixtures.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -sm | tr ' ' '-')
fixture=$(mktemp -d)
finish() {
    local rc=$? result=FAIL
    rm -rf -- "$fixture"
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=191 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if (( rc != 0 )); then exit 1; fi
}
trap finish EXIT
# Build the standalone crate outside the launcher workspace.
cp -R ragon-rs/{node-monitor,monitor,log,node-locator,safegit,vectors} "$fixture/"
cargo test --manifest-path "$fixture/node-monitor/Cargo.toml" --lib repair_tests:: | tee "$fixture/results"
for name in a_dead_service_gets_three_tries_and_one_terminal_alert_across_restarts \
            a_killed_service_recovers_with_one_start_and_one_end \
            no_input_starts_a_model_removes_a_cache_or_drains; do
    grep -Fxq "test repair_tests::$name ... ok" "$fixture/results"
done
