#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo,python3
# hosted=true workflow=release-dry-run.yml,build-clients.yml,windows.yml
# covers: the watchdog's kill and hang repairs, the record of its actions across a restart and the delivery of its
# alert, as built. The hardware reset timer is not built and is not shown here (tracker #196 names where it moved).
# Two halves. The tests run on this machine, against a stand-in for the computer and for the Matrix service. The real
# service managers are the hosted steps that #197's script reads: each needs a computer of its own.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 196 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# The watchdog builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
# A compiler cache server started here would keep the temporary folder of this run, which is removed, and fail every
# later build on the machine.
export RUSTC_WRAPPER=
for name in \
    repair_tests::every_killed_or_hung_service_is_restarted_once_and_never_with_the_switch_off \
    repair_tests::a_service_that_stays_dead_gets_one_restart_and_then_an_alert \
    status_tests::a_failed_ladder_alerts_once_and_the_page_keeps_its_actions \
    status_tests::a_test_alert_and_the_page_need_no_other_service \
    alert_tests::a_real_exchange_needs_an_acknowledgement; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    (cd "$fixture/source/ragon-rs/watchdog" && cargo test --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done

# Killed and hung services against systemd, launchd and the Windows service manager.
rc=0
RUN_ISSUE=197 RUN_EVIDENCE="$RUN_EVIDENCE/service-managers" bash "$RUN_REPO/runs/197.sh" \
    > "$RUN_EVIDENCE/service-managers.log" 2>&1 || rc=$?
# Its receipt is #197's: the last line of this run is the only one to be read.
grep -v '^RUN-RESULT' "$RUN_EVIDENCE/service-managers.log" || true
if [[ $rc == 75 ]]; then
    rm -rf -- "$fixture"
    trap - EXIT
    exit 75
fi
[[ $rc == 0 ]] || exit 1
finish_run
