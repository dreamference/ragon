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
names=(restart_does_not_dispatch_occurrence_already_started_from_saved_queue
    restart_keeps_a_queued_occurrence_due_when_a_manual_run_was_launched)
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test scheduler -- --exact "${names[@]}" 2>&1 | tee "$RUN_EVIDENCE/scheduler.log"
for name in "${names[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/scheduler.log"
done
grep -Eq '^test result: ok\. 2 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out' "$RUN_EVIDENCE/scheduler.log"
finish_run
