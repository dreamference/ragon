#!/usr/bin/env bash
# est_minutes=3
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
if [[ $platform == linux || $platform == darwin ]] && [[ $EUID != 0 ]] &&
    cargo test --locked --manifest-path ragon-rs/update-rollback/Cargo.toml --test version_file \
        a_failed_give_back_keeps_the_saved_version -- --exact; then
    result=PASS
fi
printf 'RUN-RESULT issue=6308 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
