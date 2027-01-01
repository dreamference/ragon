#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5074 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
[[ $RUN_PLATFORM != darwin ]] || export RUN_PLATFORM=mac
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5074 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts
# The launcher manifest belongs to the exported workspace, not this standalone crate.
rm "$fixture/source/ragon-rs/Cargo.toml"
name=a_heartbeat_answers_nothing_in_a_turn_a_tab_was_given
log="$RUN_EVIDENCE/5074.log"
cargo test --manifest-path "$fixture/source/ragon-rs/automations-runner/Cargo.toml" --test runner "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
