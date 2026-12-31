#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=cargo
# Run script for tracker #6304: a --lan server keeps answering to its certificate's overlay name while remote.json is damaged.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6304 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
# One test a run: expect_cargo_pass reads the summary of a single test.
for name in cli::tests::a_damaged_record_leaves_the_certificates_overlay_name_served \
    cli::tests::a_record_rewritten_during_the_start_gives_one_set_of_names; do
    (cd "$fixture/src/codex-rs" && cargo test --release -p ragon-web-server --lib -- --exact "$name") 2>&1 |
        tee "$RUN_EVIDENCE/cargo.log"
    expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
done
finish_run
