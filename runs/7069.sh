#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=platform-specific kit=none tools=cargo
set -euo pipefail

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-7069}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}}"
source "$RUN_REPO/runs/common.bash"
start_run 7069 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=watch::tests::a_new_tree_in_a_knowledge_folder_is_watched_whole
cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$RUN_REPO/ragon-docs-rs/Cargo.toml" \
    --lib "$test_name" -- --exact 2>&1 | tee "$fixture/test.log"
expect_cargo_pass "$fixture/test.log" "$test_name"
finish_run
