#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=git,cargo,bwrap,systemd-run,sleep
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" RUN_ISSUE=7231
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7231 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
export RAGON_REQUIRE_INDEXERS=1
name=index_lifecycle_telemetry_reports_supervisor_failure_before_execution
log="$RUN_EVIDENCE/index.log"
cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" \
    --manifest-path "$RUN_REPO/ragon-code-rs/Cargo.toml" --test index "$name" -- --exact > "$log" 2>&1 || {
    tail -n 25 "$log"
    exit 1
}
grep -Fxq "test $name ... ok" "$log"
finish_run
