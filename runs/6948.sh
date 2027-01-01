#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6948 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 6948 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs contracts
rm -- "$fixture/source/ragon-rs/Cargo.toml"
unset RAGON_API_KEY
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
name=matrix_sidecar::tests::managed_matrix_redeems_with_the_node_service_key
cargo test --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" --lib "$name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/6948.log"
expect_cargo_pass "$RUN_EVIDENCE/6948.log" "$name"
finish_run
