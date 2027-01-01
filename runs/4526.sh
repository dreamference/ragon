#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=4526 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
[[ $RUN_PLATFORM != darwin ]] || export RUN_PLATFORM=mac
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 4526 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts
# The launcher manifest belongs to the exported workspace, not this standalone crate.
rm "$fixture/source/ragon-rs/Cargo.toml"
name=a_saved_address_inside_the_vpn_is_asked_nothing_and_is_up_while_the_overlay_is
log="$RUN_EVIDENCE/4526.log"
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test saved_host "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
