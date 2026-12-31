#!/bin/sh
# Tests `ragon-automations-cli` against the agreed interface `ragon-rs-automations@1` (the
# stand-in by default, or the real implementation when `AGREED_INTERFACE=ragon-rs-automations@1`
# and `AGREED_INTERFACE_IMPL=real` are set). `ragon-rs/Cargo.toml` inherits from the Codex
# workspace, so the crate, its sibling dependencies, the vectors and the contract are copied into a
# scratch tree that preserves their relative paths.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/ragon-rs"
cp -r "$here" "$work/ragon-rs/automations-cli"
cp -r "$root/ragon-rs/automations-sched" "$work/ragon-rs/automations-sched"
cp -r "$root/ragon-rs/airgapped" "$work/ragon-rs/airgapped"
cp -r "$root/ragon-rs/safegit" "$work/ragon-rs/safegit"
cp -r "$root/ragon-rs/supervisor" "$work/ragon-rs/supervisor"
cp -r "$root/ragon-rs/node-locator" "$work/ragon-rs/node-locator"
cp -r "$root/ragon-rs/primary-store" "$work/ragon-rs/primary-store"
cp -r "$root/ragon-rs/remote-node" "$work/ragon-rs/remote-node"
cp -r "$root/ragon-rs/node-package" "$work/ragon-rs/node-package"
cp -r "$root/ragon-rs/update-rollback" "$work/ragon-rs/update-rollback"
cp -r "$root/ragon-rs/watchdog" "$work/ragon-rs/watchdog" # a file of it is in update-rollback on a Mac
cp -r "$root/ragon-rs/log" "$work/ragon-rs/log"
cp -r "$root/ragon-rs/telemetry-store" "$work/ragon-rs/telemetry-store"
cp -r "$root/ragon-rs/vectors" "$work/ragon-rs/vectors"
cp -r "$root/contracts" "$work/contracts"
if [ -d "$root/ragon-rs/automations" ]; then
    cp -r "$root/ragon-rs/automations" "$work/ragon-rs/automations"
fi
rm -rf "$work/ragon-rs/automations-cli/target" "$work/ragon-rs/automations-sched/target"
PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
cd "$work/ragon-rs/automations-cli"
"${CARGO:-cargo}" test "$@"
