#!/usr/bin/env bash
# Run script for tracker #4850, the queue and the batcher of the telemetry store. est_minutes=4
# The queue refuses what is over its bounds, gives batches out by number, bytes and time, and gives out what
# is left when it is closed: the crate's contract tests, on the real type.
#   bash runs/4850-queue.sh
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
work="$(mktemp -d)" || exit 1
trap 'rm -rf "$work"' EXIT
finish() {
    echo "RUN-RESULT issue=4850 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ]
    exit
}
# Outside the launcher's own manifest, as every crate of ragon-rs is tested alone.
cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || finish FAIL
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
(cd "$work/ragon-rs/telemetry-store" && cargo test --test queue) || finish FAIL
finish PASS
