#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
# Tracker #6932: the Signal bridge of a node paired with a primary opens no connection to Signal.
# First the daemon with a stand-in signal-cli, then the role that `ragon web` tells it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6932 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
# The crates build by themselves only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
check() {
    local crate=$1 name=$2
    shift 2
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/$crate/Cargo.toml" \
        "$@" "$name" -- --exact > "$RUN_EVIDENCE/$crate.log" 2>&1 ||
        { tail -n 30 "$RUN_EVIDENCE/$crate.log"; return 1; }
    expect_cargo_pass "$RUN_EVIDENCE/$crate.log" "$name"
}
check signal a_bridge_left_on_a_secondary_node_does_not_connect_to_signal --test daemon
check web the_bridge_on_this_machine_is_told_the_nodes_role --test primary_only
finish_run
