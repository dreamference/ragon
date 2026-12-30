#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# A private loopback hub and disposable client home reproduce a restored-device conflict.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5798 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts dreamference
cd "$fixture/source"
rm ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
run_tests() {  # CRATE TARGET NAME...: each named test must have run and passed.
    local crate=$1 target=$2 name
    shift 2
    # shellcheck disable=SC2086
    cargo test --manifest-path "ragon-rs/$crate/Cargo.toml" $target -- --exact "$@" | tee "$RUN_EVIDENCE/$crate.log"
    for name; do grep -Fq "test $name ... ok" "$RUN_EVIDENCE/$crate.log"; done
}
run_tests sync "--test sync" \
    restored_device_rollout_reports_stable_divergence \
    excluding_the_folder_of_a_held_conversation_takes_it_off_the_hub \
    deleting_a_held_conversation_here_deletes_it_on_the_hub \
    a_held_conversation_is_archived_and_deleted_from_another_device \
    a_fork_of_a_held_conversation_ends_the_shown_conflict_and_keeps_both_histories
finish_run
