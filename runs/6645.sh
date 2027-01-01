#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac scope=shared tools=cargo,python3.11,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6645
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6645 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=night::tests::empty_client_queue_suggests_sending_to_the_primary
# An empty HOME makes a node or a ragon-admin box a client for this one test, so it cannot skip.
mkdir -p "$fixture/home"
env HOME="$fixture/home" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    cargo test --profile ci-test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" \
    -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/regression.log"
expect_cargo_pass "$RUN_EVIDENCE/regression.log" "$name"
cargo test --profile ci-test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" \
    -- night::tests:: 2>&1 | tee "$RUN_EVIDENCE/area.log"
finish_run
