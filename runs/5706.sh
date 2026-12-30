#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5706 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/desk ragon-rs/airgapped ragon-rs/safegit
cd "$fixture/source/ragon-rs/desk"
cargo test --lib --jobs "${CARGO_BUILD_JOBS:-4}" check_help_does_not_initialize_desk 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" 'tests::check_help_does_not_initialize_desk'
finish_run
