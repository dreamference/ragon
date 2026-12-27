#!/usr/bin/env bash
# Run script for tracker #4850, the files of the telemetry store and their reader. est_minutes=4
# The writer closes segments by size and age, keeps the storage limits over its files and the old ones,
# counts records and survives a bad disk; the Admin view reads the new files, the old ones and both.
#   bash runs/4850-files.sh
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
(cd "$work/ragon-rs/telemetry-store" && cargo test --test files --test files_life) || finish FAIL
(cd "$work/ragon-rs/log" && cargo test --test telemetry_view_otlp) || finish FAIL
finish PASS
