#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6768
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6768 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs/profile ragon-rs/node-locator ragon-rs/safegit
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
cargo test --manifest-path "$fixture/source/ragon-rs/profile/Cargo.toml" --test profile_window \
    a_marker_left_by_a_killed_window_is_logged_alerted_and_does_not_block_the_next -- --exact 2>&1 | tee "$RUN_EVIDENCE/profile_window.log"
expect_cargo_pass "$RUN_EVIDENCE/profile_window.log" a_marker_left_by_a_killed_window_is_logged_alerted_and_does_not_block_the_next
finish_run
