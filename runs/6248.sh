#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,macos scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6248}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6248 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs/loop-guard
cd "$fixture/source"
cat > Cargo.toml <<'TOML'
[workspace]
members = ["ragon-rs/loop-guard"]
resolver = "3"

[workspace.dependencies]
flate2 = "1"
serde_json = "1"
TOML

name=tests::a_long_period_keeps_exactly_one_copy
log="$RUN_EVIDENCE/6248-cargo.log"
cargo test -p ragon-loop-guard --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
