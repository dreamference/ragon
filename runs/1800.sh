#!/usr/bin/env bash
# est_minutes=5
# needs=none
set -eu
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
head=$(git -C "$root" rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
result=FAIL
tmp=$(mktemp -d)
finish() {
    rm -rf -- "$tmp"
    echo "RUN-RESULT issue=1800 result=$result platform=$platform head=$head needs=none"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
[[ $(uname -s) == Linux ]]
for crate in log vectors monitor node-locator node-monitor safegit; do
    cp -R "$root/ragon-rs/$crate" "$tmp/$crate"
done
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$tmp/target"}
cargo test --manifest-path "$tmp/log/Cargo.toml" -j 4 root_is_let_in_at_the_engines_endpoint
cargo test --manifest-path "$tmp/node-monitor/Cargo.toml" -j 4 --test telemetry_writer
result=PASS
