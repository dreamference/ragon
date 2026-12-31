#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5957 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5957 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
else
    export_codex
    workspace=$fixture/src/codex-rs
fi
cmp "$RUN_REPO/ragon-rs/src/uninstall_mac.rs" "$workspace/ragon/src/uninstall_mac.rs"
cmp "$RUN_REPO/ragon-rs/src/uninstall_mac_tests.rs" "$workspace/ragon/src/uninstall_mac_tests.rs"
cd "$workspace"
name=uninstall::mac::tests::an_uninstall_refuses_while_an_installer_holds_the_lock
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
