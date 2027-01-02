#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" RUN_ISSUE=7162
source "$RUN_REPO/runs/common.bash"
start_run 7162 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
log="$RUN_EVIDENCE/router.log"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" \
    --manifest-path "$RUN_REPO/ragon-code-rs/Cargo.toml" --test router index_state_ > "$log" 2>&1 ||
    { tail -n 35 "$log"; exit 1; }
grep -Eq '^test result: ok\. 6 passed; 0 failed; 0 ignored;' "$log"
for name in \
    damaged_only_status_gives_recovery \
    damaged_only_does_not_advertise_ready_tools \
    graph_data_error_preserves_exact_definition \
    status_distinguishes_a_truncated_manifest_from_absence
do
    grep -Fxq "test index_state_$name ... ok" "$log"
done
for name in \
    damaged_only_cli_definition_gives_recovery \
    mcp_distinguishes_absent_building_and_damaged
do
    grep -Fxq "test index_state_$name - should panic ... ok" "$log"
done
finish_run
