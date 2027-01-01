#!/usr/bin/env bash
# Tracker #5221. A test program that is not installed is named, a search path without a full folder is refused, and
# an editor is not taken from the project.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git

set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5221 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/delegate ragon-rs/airgapped ragon-rs/safegit ragon-rs/automations ragon-rs/automations-cli \
    ragon-rs/automations-sched ragon-rs/log ragon-rs/node-locator ragon-rs/node-package ragon-rs/primary-store \
    ragon-rs/remote-node ragon-rs/supervisor ragon-rs/telemetry-store ragon-rs/update-rollback \
    ragon-rs/vectors contracts/ragon-rs-automations || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}

check() {
    local crate=$1 name=$2
    shift 2
    (cd "$fixture/source/ragon-rs/$crate" && cargo test -j "${CARGO_BUILD_JOBS:-4}" "$@" -- --exact "$name") 2>&1 |
        tee "$RUN_EVIDENCE/$crate.log"
    expect_cargo_pass "$RUN_EVIDENCE/$crate.log" "$name"
}
check delegate tools::tests::a_test_program_that_is_not_installed_is_named_and_nothing_is_started --lib || exit 1
check safegit programs::tests::a_search_path_that_names_no_folder_in_full_is_refused --lib || exit 1
check automations-cli an_editor_named_without_a_folder_does_not_come_from_the_project --test cli || exit 1
finish_run
