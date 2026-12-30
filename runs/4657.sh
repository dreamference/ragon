#!/usr/bin/env bash
# est_minutes=8 needs=none
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
log="$work/test.log"
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    printf 'RUN-RESULT issue=4657 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

# Extract the checked-out revision as standalone crates. The launcher manifest belongs
# in the pinned workspace and cannot be loaded as these crates' parent here.
git archive "$head" | tar -xf - -C "$work"
rm -- "$work/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"

test_name=a_windows_rerun_preserves_or_refuses_an_unpaired_surrogate_in_an_extension
cargo test --release --jobs "${CARGO_BUILD_JOBS:-4}" --manifest-path "$work/ragon-rs/remote-node/Cargo.toml" \
    --lib "$test_name" -- --include-ignored | tee "$log"
grep -Eq "^test ([[:alnum:]_]+::)+$test_name \.\.\. ok$" "$log"
