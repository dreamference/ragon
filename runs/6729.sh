#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=platform-specific kit=none tools=cargo
# covers: tracker #6729, on the built `ragon automations` command line and its tests.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6729 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache server started here would keep this run's temporary folder.
export RUSTC_WRAPPER=
for name in enable_warns_when_lingering_is_off doctor_warns_when_lingering_is_off; do
    log="$RUN_EVIDENCE/$name.log"
    sh "$RUN_REPO/ragon-rs/automations-cli/test.sh" --test enable "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
