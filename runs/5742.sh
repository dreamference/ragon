#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,mac,spark scope=shared kit=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5742}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5742 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
if [[ -z ${RUN_LAUNCHER_TEST_BIN:-} ]]; then
    export_codex
    cd "$fixture/src/codex-rs"
    launcher=(cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib --)
else
    launcher=("$RUN_LAUNCHER_TEST_BIN")
fi
name=update::e2e::mac_node_exporter::retry_completes_after_interruption_before_start
"${launcher[@]}" --exact "$name" | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$name"
finish_run
