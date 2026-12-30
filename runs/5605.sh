#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5605 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped
name=bundle::tests::swap_preserves_undo_when_an_interrupted_install_is_retried
cargo test --manifest-path "$fixture/source/ragon-rs/desk/Cargo.toml" --lib -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
