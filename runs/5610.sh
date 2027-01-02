#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5610}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5610 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
names=(
    cli::tests::an_installed_mac_node_passes_the_lan_check_of_both_commands
    cli::tests::the_mac_lan_refusal_fits_a_client_and_a_node
    cli::tests::a_mac_users_opt_out_and_the_nodes_denial_hold_and_the_node_needs_its_id
    cli::tests::mac_lan_denies_unresolved_policy
    cli::tests::start_reports_a_bad_port_before_the_lan_check
)
for name in "${names[@]}"; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
done
finish_run
