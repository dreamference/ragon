#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6317
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6317 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# The crate's own runner: it copies the crate and its dependencies out of the codex workspace.
copy_source ragon-rs contracts
AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real sh "$fixture/source/ragon-rs/automations-cli/test.sh" \
    --release --test cli import_ignores_only_exact_trashed_automation_id -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo-0.log" import_ignores_only_exact_trashed_automation_id
finish_run
