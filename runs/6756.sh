#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared
# The test creates its own files and repositories.
set -euo pipefail

issue=6756
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s)-$(uname -m)}
log=$(mktemp)

receipt() {
    local rc=$? result=FAIL
    rm -f -- "$log"
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
    if (( rc != 0 )); then exit 1; fi
}
trap receipt EXIT

cd "$repo/ragon-code-rs"
check() {
    local target=$1 test=$2
    cargo test --locked -j 4 --lib "$test" -- --exact >"$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
    grep -Fxq "test $test ... ok" "$log" || { tail -n 25 "$log"; exit 1; }
    printf 'PASS %s::%s\n' "$target" "$test"
}

check src/manifest.rs manifest::tests::manifest_save_refuses_payload_above_state_read_cap
check src/index/store.rs index::store::tests::an_install_whose_manifest_is_too_large_keeps_the_previous_store
