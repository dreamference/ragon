#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5652 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The task refuses a worktree under the system temp directory.
worktree_fixture=$(mktemp -d "$HOME/.ragon-run-5652.XXXXXX")
cleanup_run() {
    rm -rf -- "$worktree_fixture"
}
copy_source ragon-rs contracts || exit 1
cd "$fixture/source"
rm ragon-rs/Cargo.toml
for name in \
    stdio_task::cancelled_stdio_task_exits_without_writing_back \
    stdio_task::eof_stops_stdio_task_without_writing_back \
    stdio_task::cancelled_acceptance_does_not_write_back \
    stdio_task::eof_during_acceptance_does_not_write_back; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    RUN_EVIDENCE="$worktree_fixture" CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
        cargo test --jobs "${CARGO_BUILD_JOBS:-4}" --manifest-path ragon-rs/delegate/Cargo.toml \
        --test commands "$name" -- --exact >"$log" 2>&1 || { tail -n 40 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name"
    tail -n 12 "$log"
done
finish_run
