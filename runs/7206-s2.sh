#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7206 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"

for test in \
    auth::pin::name_tests::a_reissued_authority_with_the_same_key_is_no_change \
    auth::prove::tests::a_saved_sign_in_connects_twice_after_its_authority_ends \
    auth::prove::tests::a_new_key_after_expiry_explains_how_to_confirm_replacement; do
    log="$RUN_EVIDENCE/${test##*::}.log"
    cargo test --release -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" -- --exact "$test" 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test"
done
finish_run
