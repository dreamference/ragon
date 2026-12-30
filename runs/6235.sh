#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,windows scope=shared
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6235 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
fixture=$(mktemp -d)
cp -R ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped "$fixture/"
cargo test -j "${RUN_CARGO_JOBS:-4}" --manifest-path "$fixture/desk/Cargo.toml" --lib \
    undo::git_store::git_reader_tests::git_reader_timeout_ends_the_child_holding_stdout -- --exact
