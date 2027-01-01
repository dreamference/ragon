#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared tools=cargo,node
# Exercise the web crate with an isolated TLS peer and no push provider account.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7146 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The launcher manifest belongs to the patched workspace, outside this standalone test.
copy_source --exclude=ragon-rs/Cargo.toml ragon-rs contracts dreamference
manifest=$fixture/source/ragon-rs/web/Cargo.toml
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
test=refused_pushes_report_content_free_diagnostics
if cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$manifest" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" --test phone_push -- "$test" --ignored --exact \
    2>&1 | tee "$RUN_EVIDENCE/$test.log"; then
    printf '%s\n' 'The push diagnostic now passes. Remove the expected-failure marker.' >&2
    exit 1
fi
grep -Fq 'bug #7146 P05: push failures should name status codes and transport failures' "$RUN_EVIDENCE/$test.log"
grep -Eq '^test result: FAILED\. 0 passed; 1 failed;' "$RUN_EVIDENCE/$test.log"
node "$RUN_REPO/ragon-rs/web/tests/phone_page.mjs" "$RUN_REPO/ragon-rs/web/static/phone.js" |
    tee "$RUN_EVIDENCE/phone-page.log"
finish_run
