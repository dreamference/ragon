#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,mac scope=shared kit=none tools=cargo,git,python3.11
# Tracker #4763: an interrupted desktop swap restores the recorded copy, and a failed publish is rolled back.
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4763 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$fixture/home"
mkdir "$HOME"
cd "$fixture/src/codex-rs"
for case in restores_the_recorded_copy rolls_back_a_failed_publish; do
    name=update::tests::interrupted_desktop_swap_$case
    cargo test --release -j6 -p ragon-launcher --lib "$name" -- --exact > "$RUN_EVIDENCE/$case.log" 2>&1 || {
        tail -n 40 "$RUN_EVIDENCE/$case.log"
        exit 1
    }
    expect_cargo_pass "$RUN_EVIDENCE/$case.log" "$name"
done
finish_run
