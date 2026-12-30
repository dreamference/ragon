#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5626 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cmp "$RUN_REPO/ragon-rs/src/node.rs" "$fixture/src/codex-rs/ragon/src/node.rs"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$fixture/home" CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
mkdir "$HOME"
cd "$fixture/src/codex-rs"
name=node::tests::stopped_own_node_advice_matches_platform
cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
