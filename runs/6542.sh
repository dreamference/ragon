#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=6542
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 6542 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
name=restart_does_not_dispatch_occurrence_already_started_from_saved_queue
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test scheduler -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/scheduler.log"
expect_cargo_pass "$RUN_EVIDENCE/scheduler.log" "$name"
finish_run
