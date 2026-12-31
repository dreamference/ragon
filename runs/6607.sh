#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,mac,windows scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6607
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6607 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source .
rm "$fixture/source/ragon-rs/Cargo.toml"
name=cli::tests::a_second_serve_preserves_the_first_homes_status
log="$RUN_EVIDENCE/cargo.log"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
