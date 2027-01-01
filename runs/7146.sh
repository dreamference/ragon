#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared tools=cargo,node
# Exercise the web crate with an isolated TLS peer and no push provider account.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7146 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
manifest=$RUN_REPO/ragon-rs/web/Cargo.toml
for test in encrypted_push_is_posted_to_the_tls_peer push_key_survives_restart_and_a_damaged_key_is_replaced; do
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$manifest" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" --lib -- "phone_push::tests::$test" --exact \
        2>&1 | tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "phone_push::tests::$test"
done
test=an_existing_subscription_can_receive_a_push_after_delivery_failure
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$manifest" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" --test phone_push -- "$test" --exact \
    2>&1 | tee "$RUN_EVIDENCE/$test.log"
expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$test"
node "$RUN_REPO/ragon-rs/web/tests/phone_page.mjs" "$RUN_REPO/ragon-rs/web/static/phone.js" |
    tee "$RUN_EVIDENCE/phone-page.log"
finish_run
