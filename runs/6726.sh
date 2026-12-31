#!/usr/bin/env bash
# Tracker #6726: a model journal that cannot be read fails the rollback.
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared tools=cargo kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6726 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The crate builds alone, outside the Codex workspace.
copy_source ragon-rs/node-package || exit 1
cd "$fixture/source/ragon-rs/node-package"
# A target of its own: a shared one can hand back a binary built from another tree.
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
cargo test -j 4 models::tests::a_journal_that_cannot_be_read_is_an_error_and_keeps_the_rollback_copies -- --exact 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" models::tests::a_journal_that_cannot_be_read_is_an_error_and_keeps_the_rollback_copies || exit 1
finish_run
