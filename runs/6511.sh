#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared tools=cargo
set -euo pipefail
cd "${RUN_REPO:?}"
source runs/common.bash
start_run 6511 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-code-rs ragon-rs tests/fixtures/code_index
cd "$fixture/source"
name=policy_does_not_claim_an_index_in_fresh_repo
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" cargo test --locked \
    --manifest-path ragon-code-rs/Cargo.toml --test submodules -- --exact "$name" \
    2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
