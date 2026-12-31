#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared tools=cargo
set -euo pipefail
cd "${RUN_REPO:?}"
source runs/common.bash
start_run 6493 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-docs-rs ragon-rs ragon-code-rs/src/index/quiet_hours.rs
cd "$fixture/source"
name=eviction_holds_the_entry_lock_while_removing
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" cargo test --locked \
    --manifest-path ragon-docs-rs/Cargo.toml --test index -- --exact "$name" \
    2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
