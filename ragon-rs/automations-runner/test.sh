#!/bin/sh
# Tests the runner against the agreed interface ragon-rs-automations@1 (the stand-in, or the real
# implementation when AGREED_INTERFACE and AGREED_INTERFACE_IMPL select it). The crate sits in
# ragon-rs/, whose manifest only parses inside the Codex workspace, so the crate, safegit and the
# contract are copied into a scratch tree that keeps their relative paths.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/ragon-rs"
cp -r "$here" "$work/ragon-rs/automations-runner"
cp -r "$root/ragon-rs/airgapped" "$work/ragon-rs/airgapped"
cp -r "$root/ragon-rs/safegit" "$work/ragon-rs/safegit"
for part in supervisor log node-package telemetry-store vectors primary-store; do cp -r "$root/ragon-rs/$part" "$work/ragon-rs/$part"; done
cp -r "$root/ragon-rs/desk" "$work/ragon-rs/desk"
cp -r "$root/ragon-rs/airgapped" "$work/ragon-rs/airgapped"
cp -r "$root/contracts" "$work/contracts"
if [ -d "$root/ragon-rs/automations" ]; then cp -r "$root/ragon-rs/automations" "$work/ragon-rs/automations"; fi
rm -rf "$work/ragon-rs/automations-runner/target"
PATH="$PATH:$HOME/.cargo/bin"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
cd "$work/ragon-rs/automations-runner"
cargo test "$@"
