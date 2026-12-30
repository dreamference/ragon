#!/usr/bin/env bash
# est_minutes=3
# needs=none
set -uo pipefail

platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=unknown
work=
issue=5999
finish() {
    status=$?
    if [[ -n "$work" ]]; then rm -rf -- "$work"; fi
    result=FAIL
    if [[ "$status" == 0 ]]; then result=PASS; else status=1; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' \
        "$issue" "$result" "$platform" "$head"
    exit "$status"
}
trap finish EXIT
set -e
cd "$(dirname "$0")/.."
head="$(git rev-parse HEAD)"
work="$(mktemp -d)"
git archive "$head" ragon-rs/profile ragon-rs/node-locator ragon-rs/safegit | tar -x -C "$work"
cargo test --manifest-path "$work/ragon-rs/profile/Cargo.toml" --test profile_run \
    fanout_cli_requires_window_before_posting -- --exact
