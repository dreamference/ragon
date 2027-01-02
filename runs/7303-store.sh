#!/usr/bin/env bash
# est_minutes=6
# Prove the stored sign-in update with temporary homes and an in-process proof stand-in.
set -uo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL

if cargo test --manifest-path "$root/ragon-rs/primary-store/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}"; then
    result=PASS
fi

printf 'RUN-RESULT issue=7303 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
