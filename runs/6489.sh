#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6489 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source contracts ragon-rs
(cd "$fixture/source/ragon-rs/desk" && cargo test -j "${RAGON_RUN_CARGO_JOBS:-4}" --lib tests::a_pdf_check_never_offers_the_office_install -- --exact) \
    2>&1 | tee "$RUN_EVIDENCE/desk.log"
expect_cargo_pass "$RUN_EVIDENCE/desk.log" tests::a_pdf_check_never_offers_the_office_install
finish_run
