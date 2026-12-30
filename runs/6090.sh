#!/usr/bin/env bash
# est_minutes=3
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
if cargo test --locked --manifest-path ragon-rs/update-rollback/Cargo.toml --test rollback \
    a_failed_stop_recovers_at_the_next_boot_without_entering_repair -- --exact; then
    result=PASS
fi
printf 'RUN-RESULT issue=6090 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
