#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=7115
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 7115 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm -f -- "$fixture/source/ragon-rs/Cargo.toml"
name=accounts_forward::tests::device_code_start_keeps_the_public_host_of_the_secondary
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/accounts-forward.log"
expect_cargo_pass "$RUN_EVIDENCE/accounts-forward.log" "$name"
finish_run
