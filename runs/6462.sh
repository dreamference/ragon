#!/usr/bin/env bash
# Tracker #6462: a Mac node's Dashboard shows the memory it has and uses, or that it could not measure it.
# est_minutes=15 needs=none platform=mac scope=platform-specific kit=none tools=cargo,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6462 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
copy_source desktop/ui desktop/shared ragon-rs || exit 1
cd "$fixture/source"
# The web crate builds by itself only without the launcher's manifest above it.
rm ragon-rs/Cargo.toml || exit 1
for name in a_machine_that_cannot_be_measured_reports_no_memory_figure a_mac_reports_its_own_memory_and_what_is_in_use \
    reading_the_memory_again_keeps_no_further_host_port_reference; do
    cargo test --manifest-path ragon-rs/web/Cargo.toml --lib -j "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -- --exact "admin::native_runner::tests::$name" \
        2>&1 | tee "$RUN_EVIDENCE/cargo-$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/cargo-$name.log" "admin::native_runner::tests::$name" || exit 1
done
cd desktop/ui
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/admin/pages/dashboard/dashboardRealTransport.test.tsx --reporter=json \
    --outputFile="$RUN_EVIDENCE/vitest.json" 2>&1 | tee "$RUN_EVIDENCE/vitest.log"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 8 || exit 1
finish_run
