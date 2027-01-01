#!/usr/bin/env bash
# est_minutes=8 needs=none scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=7126 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7126 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts dreamference
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
name=ragon_web_ask_reports_a_failed_completion_with_or_without_partial_text
log="$RUN_EVIDENCE/server.log"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
    -j "${CARGO_BUILD_JOBS:-4}" --test server "$name" -- --exact --include-ignored \
    > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
expect_cargo_pass "$log" "$name"
finish_run
