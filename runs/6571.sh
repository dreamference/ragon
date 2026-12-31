#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
# covers: A Matrix picture with a generic MIME type is handled as a picture.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6571}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6571 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The crate builds beside its neighbours, without the folder's workspace file.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= cargo test --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" \
    matrix::tests::an_image_event_with_a_generic_mime_is_a_picture -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/6571.log"
expect_cargo_pass "$RUN_EVIDENCE/6571.log" matrix::tests::an_image_event_with_a_generic_mime_is_a_picture
finish_run
