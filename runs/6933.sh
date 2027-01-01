#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# Tracker #6933: the late end of an answer read back after a reconnection does not end the next question.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6933 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
# The chat crate builds by itself only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=a_late_end_of_an_answer_already_read_back_does_not_end_the_next_question
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" \
    --test hub "$name" -- --exact > "$RUN_EVIDENCE/hub.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/hub.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/hub.log" "$name"
finish_run
