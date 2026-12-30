#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,mac kit=none tools=cargo,python3
# covers: the Linux Alerts row keeps disk-full, its detail and storage.clean; the native Alerts action lists the low-disk alert.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5813 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUSTC_WRAPPER=
if [[ $RUN_PLATFORM == linux ]]; then
    prepare_run_python || exit 1
    (cd "$RUN_REPO" && run_pytest 1 tests/test_admin_local_reads.py::test_disk_alert_keeps_detail_and_cleanup_on_threshold_crossing) || exit 1
fi
copy_source ragon-rs || exit 1
rm "$fixture/source/ragon-rs/Cargo.toml"
name=admin::native_runner::tests::native_alerts_lists_the_active_disk_cleanup
(cd "$fixture/source/ragon-rs/web" && cargo test --lib "$name" -- --exact) 2>&1 | tee "$RUN_EVIDENCE/${name##*::}.log"
expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name" || exit 1
finish_run
