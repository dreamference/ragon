#!/usr/bin/env bash
# est_minutes=30 needs=none platform=mac,linux scope=platform-specific:mac kit=none tools=git,python3,cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6689}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6689 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
export_codex
cd "$fixture/src/codex-rs"
name=node_model_transfer::tests::powershell_refusal_falls_back_to_the_legacy_model_receiver
cargo test --release -j "${RAGON_RUN_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
