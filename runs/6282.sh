#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac scope=shared kit=none tools=python3.11,cargo,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6282
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6282 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
(cd "$fixture/src/codex-rs" && cargo test --release -p ragon-launcher --lib night_send::tests::a_drop_during_the_hand_off_reaches_the_node -- --exact) 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo-0.log" night_send::tests::a_drop_during_the_hand_off_reaches_the_node
(cd "$fixture/src/codex-rs" && cargo test --release -p ragon-launcher --lib night_send::tests::a_hand_off_another_sender_already_recorded_is_not_cancelled -- --exact) 2>&1 | tee "$RUN_EVIDENCE/cargo-1.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo-1.log" night_send::tests::a_hand_off_another_sender_already_recorded_is_not_cancelled
finish_run
