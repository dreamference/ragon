#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6299 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6299 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts || exit 1
rm -- "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
name=run_completion_and_mark_preserve_latest_result_and_pin
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test api "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/6299.log"
expect_cargo_pass "$RUN_EVIDENCE/6299.log" "$name"
finish_run
