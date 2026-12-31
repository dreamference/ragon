#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac scope=platform-specific kit=none tools=cargo,git
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4694 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped ragon-rs/vectors
for name in undo_brings_a_deleted_file_back_with_its_extended_attributes \
    undo_puts_a_changed_extended_attribute_back \
    a_snapshot_without_attributes_leaves_those_of_unchanged_files \
    a_file_with_an_attribute_over_the_limit_is_not_stored; do
    cargo test --manifest-path "$fixture/source/ragon-rs/desk/Cargo.toml" --lib -- \
        "undo::tests::$name" --exact 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "undo::tests::$name" || exit 1
done
finish_run
