#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5908 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$fixture" CARGO_INCREMENTAL=0
name=apps_refine_and_sidecars_show_command_help
log="$RUN_EVIDENCE/$name.log"
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher --test launcher_entry "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name" || exit 1
finish_run
