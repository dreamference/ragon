#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo,python3
# covers: an OCR scope stopped from outside blames no scan; the next run reads it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6705 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-docs-rs ragon-code-rs ragon-rs
rm -- "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}
name=an_ocr_scope_stopped_from_outside_leaves_the_scan_waiting
cargo test --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" --locked --test index \
    -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact --show-output 2>&1 | tee "$RUN_EVIDENCE/6705.log"
expect_cargo_pass "$RUN_EVIDENCE/6705.log" "$name"
finish_run
