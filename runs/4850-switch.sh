#!/usr/bin/env bash
# Run script for tracker #4850, the switch and the owners of the telemetry store. est_minutes=12
# On starts one store as a process of its own, off ends it at once and stores nothing sent after that, a
# store that dies comes back, one on a hung disk is ended by force, and the owner's loop never waits: the
# tests of the owner's side, of the Linux node monitor and of the supervisor, each with real processes.
#   bash runs/4850-switch.sh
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
in_crate() { (cd "$work/ragon-rs/$1" && shift && cargo test "$@") || finish FAIL; }
in_crate telemetry-store --test child --test producer
[ "$(uname -s)" != Linux ] || in_crate node-monitor --test telemetry_switch
in_crate supervisor --test telemetry_switch --test telemetry_store
in_crate telemetry-export --test generation
finish PASS
