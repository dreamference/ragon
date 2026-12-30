#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none
# Tracker #4863: two Scoop records make the updater leave the installation to Scoop.
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4863 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RUN_LAUNCHER_EXPORT:-} ]]; then
    export_codex || exit 1
    RUN_LAUNCHER_EXPORT=$fixture/src/codex-rs
fi
cd "$RUN_LAUNCHER_EXPORT"
for source_file in update.rs update_rollback.rs; do
    cmp "$RUN_REPO/ragon-rs/src/$source_file" "ragon/src/$source_file"
done
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$fixture/home"
mkdir "$HOME"
name=update::tests::scoop_owns_updates_when_its_install_and_manifest_records_are_present
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact \
    > "$RUN_EVIDENCE/cargo.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/cargo.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
