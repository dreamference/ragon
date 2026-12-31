#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
# covers: The photos of a Telegram album reach the hub as one question with its caption.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6568}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6568 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The crate builds beside its neighbours, without the folder's workspace file.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" --test telegram \
    -j "${CARGO_BUILD_JOBS:-4}" \
    a_captioned_album_is_one_question -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/6568.log"
expect_cargo_pass "$RUN_EVIDENCE/6568.log" a_captioned_album_is_one_question
finish_run
