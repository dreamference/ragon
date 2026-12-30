#!/usr/bin/env bash
# est_minutes=15 needs=none
# The regression test sets up a local forge and an index whose destination becomes unwritable during open on Linux.
issue=5457
test_name=chat_repos::tests::an_index_save_error_removes_the_unpublished_checkout
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=
finish() {
    local status=$? result=FAIL
    if [[ -n $work ]]; then rm -rf -- "$work"; fi
    if [[ $status -eq 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
work=$(mktemp -d)
cp -R ragon-rs "$work/"
cat >"$work/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML

cargo test --manifest-path "$work/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$work/target}" -p ragon-web-server --lib "$test_name" -- --exact \
    | tee "$work/test.log"
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$work/test.log"
