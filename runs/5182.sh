#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: the watchdog's page names the hardware reset timer as unavailable, because nothing arms one yet, and its
# absence keeps no model from starting. The timer itself is not built and is not shown here.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5182 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts
# The watchdog builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
# A compiler cache server started here would keep the temporary folder of this run, which is removed.
export RUSTC_WRAPPER=
platform_test=linux::tests::the_page_says_that_there_is_no_hardware_reset_timer
[[ $(uname -s) != Darwin ]] || platform_test=mac::tests::what_macos_cannot_do_is_unavailable
for name in \
    "$platform_test" \
    repair_tests::missing_protections_skip_the_step_and_say_so_on_every_platform \
    repair_tests::the_model_is_started_once_and_only_behind_every_guard; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    (cd "$fixture/source/ragon-rs/watchdog" && cargo test --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
