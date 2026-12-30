#!/usr/bin/env bash
# est_minutes=3 needs=none
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s)}
fixture=
finish() {
    local status=$? result=FAIL
    trap - EXIT
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || status=1; fi
    if [[ $status == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=6456 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT

fixture=$(mktemp -d)
cp -R "$root/ragon-rs/node-package/"{Cargo.toml,src} "$fixture/"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/Cargo.toml" --lib \
    models::tests::a_leftover_staging_journal_does_not_block_rollback -- --exact | tee "$fixture/test.log"
grep -q '1 passed; 0 failed' "$fixture/test.log"
