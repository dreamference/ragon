#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=platform-specific kit=none tools=cargo,git,python3.11,tar
# Exercise node uninstall with an install record for the advisor binary.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6211 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
workspace=${RAGON_TEST_WORKSPACE:-}
if [[ -z $workspace ]]; then
    export_codex
    workspace=$fixture/src/codex-rs
fi
cmp "$RUN_REPO/ragon-rs/src/uninstall.rs" "$workspace/ragon/src/uninstall.rs"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$fixture/home"
mkdir "$HOME"
cd "$workspace"
test_name=uninstall::tests::uninstall_node_removes_recorded_advisor_binary_on_spark
cargo test --release -p ragon-launcher --lib -- --exact "$test_name" 2>&1 | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
