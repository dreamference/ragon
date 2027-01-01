#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
# Tracker #6968: `ragon-signal serve`, started on a node whose home names a primary, waits without a
# connection to Signal. The program itself, with a stand-in signal-cli; then a single node connects.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6968 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
# The crate builds by itself only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
for name in \
    the_program_on_a_node_whose_home_names_a_primary_does_not_connect_to_signal \
    a_bridge_whose_web_does_not_know_the_role_route_connects_to_signal; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/signal/Cargo.toml" \
        --test daemon "$name" -- --exact > "$log" 2>&1 || { tail -n 30 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name" || { echo "$name did not run"; exit 1; }
done
finish_run
