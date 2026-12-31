#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
# Run script for #5493: Desk Undo takes a snapshot of a folder that holds byte-named entries, and restores it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5493 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
for name in \
    undo::tests::an_empty_folder_with_a_non_utf8_name_does_not_stop_snapshots \
    undo::tests::a_too_large_file_with_a_non_utf8_name_does_not_stop_snapshots \
    undo::tests::record_name_round_trips_raw_bytes_and_wtf8_surrogates; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/desk/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" --lib -- "$name" --exact 2>&1 |
        tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
