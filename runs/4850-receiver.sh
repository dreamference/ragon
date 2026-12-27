#!/usr/bin/env bash
# Run script for tracker #4850, the receiver of the telemetry store. est_minutes=5
# The store takes the records of this account on its private endpoints, one per component, refuses and counts
# everything else, stops without losing what had arrived, and opens no network socket: the crate's receiver
# tests, on the store as a process of its own.
#   bash runs/4850-receiver.sh
set -u
cd "$(dirname "$0")/.." || cd /
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
finish() {
    echo "RUN-RESULT issue=4850 result=$1 platform=$platform head=$head needs=none"
    [ "$1" = PASS ]
    exit
}
work="$(mktemp -d)" || finish FAIL
trap 'rm -rf "$work"' EXIT
# Outside the launcher's own manifest, as every crate of ragon-rs is tested alone.
cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || finish FAIL
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
(cd "$work/ragon-rs/telemetry-store" && cargo test --test receiver --test receiver_life --test deps) || finish FAIL
finish PASS
