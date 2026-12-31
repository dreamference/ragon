#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3,git
# covers: ragon app-server daemon update leaves a daemon whose idle chat has a background process; fake daemon.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6352 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export_codex
for name in \
    daemon_update::tests::an_idle_chat_with_a_background_process_is_at_work \
    daemon_update::tests::a_daemon_says_whether_a_chat_is_at_work; do
    log="$RUN_EVIDENCE/launcher-${name##*::}.log"
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target" cargo test -p ragon-launcher --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
