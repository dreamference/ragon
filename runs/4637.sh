#!/usr/bin/env bash
# est_minutes=15 needs=none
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
    printf 'RUN-RESULT issue=4637 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

# Extract the checked-out revision as standalone crates. The launcher manifest belongs
# in the pinned workspace and cannot be loaded as these crates' parent here.
git archive "$head" | tar -xf - -C "$work"
rm -- "$work/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"

test_name=cli::tests::overlay_and_setup_agree_on_a_remote_record_with_a_large_extension_number
cargo test --release --jobs "${CARGO_BUILD_JOBS:-4}" --manifest-path "$work/ragon-rs/web/Cargo.toml" \
    --lib "$test_name" -- --exact --include-ignored | tee "$log"
grep -Fxq "test $test_name ... ok" "$log"
