#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5765 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$fixture/home"
mkdir "$HOME"
cd "$fixture/src/codex-rs"
test=update::tests::online_release_requests_time_out_on_stalled_headers_and_body
cargo test --release -j 4 -p ragon-launcher --lib "$test" -- --exact \
    > "$RUN_EVIDENCE/release-download.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/release-download.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/release-download.log" "$test"
finish_run
