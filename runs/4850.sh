#!/usr/bin/env bash
# Run script for tracker #4850, the prototype of the telemetry store. est_minutes=6
# On Linux: 1,000 spans and 1,000 events go through the store's private sockets into its files, and the
# stock OpenTelemetry Collector reads exactly those back; with one damaged line it does not.
#   bash runs/4850.sh
# RAGON_NODE_MONITOR names a built ragon-node-monitor; without it one is built here with cargo.
# RAGON_RUN_OUT names a folder that keeps the files and the measurements.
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
version=0.167.0
case "$platform" in
    darwin-*)
        echo "Darwin checks socket delivery, both files and the owner's output. The stock Collector and /proc checks run on Linux."
        cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || finish FAIL
        (cd "$work/ragon-rs/node-monitor" && cargo test --test telemetry_store records_go_through_the_socket_into_the_files_and_to_the_owner -- --exact) > "$work/native.log" 2>&1 || { cat "$work/native.log"; finish FAIL; }
        cat "$work/native.log"
        grep -Fq 'test result: ok. 1 passed; 0 failed' "$work/native.log" || finish FAIL
        finish PASS ;;
    linux-aarch64) machine=arm64 sum=2d5c09d39b8bfb3d5d86c6d5646388ffbd59c08262129e1efa0e24a969ee14ad ;;
    linux-x86_64) machine=amd64 sum=d18d46290e760f6bdd3bed1a5d867e3431609532f429976d70082f37418872b8 ;;
    *) echo "This part runs on Linux only."; finish FAIL ;;
esac
program="${RAGON_NODE_MONITOR:-}"
if [ -z "$program" ]; then
    # Outside the launcher's own manifest, as every crate of ragon-rs is tested alone.
    cp -R ragon-rs "$work/ragon-rs" && rm "$work/ragon-rs/Cargo.toml" || finish FAIL
    target="${CARGO_TARGET_DIR:-$work/target}"
    (cd "$work/ragon-rs/node-monitor" && CARGO_TARGET_DIR="$target" cargo build --release) || finish FAIL
    program="$target/release/ragon-node-monitor"
fi
# The Collector: the release's own checksum file has to say what this script expects, and the archive too.
name="otelcol-contrib_${version}_linux_$machine.tar.gz"
from="https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v$version/$name"
mkdir "$work/collector"
curl -fsSL --retry 3 -o "$work/collector/$name.sha256" "$from.sha256" || finish FAIL
[ "$(tr -d '[:space:]' < "$work/collector/$name.sha256")" = "$sum" ] || { echo "another checksum file"; finish FAIL; }
curl -fsSL --retry 3 -o "$work/collector/$name" "$from" || finish FAIL
echo "$sum  $work/collector/$name" | sha256sum -c --quiet || finish FAIL
echo "the Collector's archive has the release's checksum $sum"
tar -xzf "$work/collector/$name" -C "$work/collector" otelcol-contrib || finish FAIL
python3 -I runs/4850_prototype.py "$program" "$work/collector/otelcol-contrib" "${RAGON_RUN_OUT:-$work/out}" || finish FAIL
finish PASS
