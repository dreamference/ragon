#!/usr/bin/env bash
# Tracker #6723: a marked file is copied where the file system has no place for the mark. The refusal is made
# with a name too long for the mark's path; no FAT volume and no Windows.
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared tools=cargo kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6723 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The crate builds alone, outside the Codex workspace.
copy_source ragon-rs/whole-write || exit 1
cd "$fixture/source/ragon-rs/whole-write"
# Its one dependency takes its version from that workspace.
sed -i.orig 's/^tempfile = { workspace = true }$/tempfile = "3"/' Cargo.toml
printf '\n[workspace]\n' >> Cargo.toml
# A target of its own: a shared one can hand back a binary built from another tree.
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
cargo test -j 4 tests::a_copy_to_a_volume_without_streams_succeeds -- --exact 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" tests::a_copy_to_a_volume_without_streams_succeeds || exit 1
finish_run
