#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-4429}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-4429-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 4429 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=admin::ask::tests::advisor_shows_the_available_log_without_asking_which_log
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
    --lib "$name" -- --exact > "$RUN_EVIDENCE/log-request.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/log-request.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/log-request.log" "$name"
finish_run
