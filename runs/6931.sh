#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=git,cargo
# Tracker #6931: the desktop installer waits while other programs come and go in a folder above the project.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6931 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex
cd "$fixture/src/codex-rs"
name=app::tests::desktop_installer_waits_while_a_folder_above_the_project_is_busy
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher --lib "$name" -- --exact \
    > "$RUN_EVIDENCE/app.log" 2>&1 || { tail -n 30 "$RUN_EVIDENCE/app.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/app.log" "$name"
finish_run
