#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5577 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/delegate ragon-rs/airgapped ragon-rs/safegit || exit 1
cd "$fixture/source/ragon-rs/delegate"
name=task::tests::pytest_prompt_uses_the_acceptance_interpreter
cargo test --lib -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
