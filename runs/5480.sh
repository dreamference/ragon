#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
# Run script for #5480: the Desk Undo store lets go of the stream list an interrupted snapshot left behind.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5480 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
for name in \
    undo::tests::a_stream_list_left_by_an_interrupted_snapshot_is_dropped \
    undo::tests::a_stream_list_an_older_release_left_is_dropped_with_its_snapshot; do
    log="$RUN_EVIDENCE/${name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/desk/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" --lib -- "$name" --exact 2>&1 |
        tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
