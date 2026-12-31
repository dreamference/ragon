#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,node
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5917 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 5917 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-launcher --lib worktree::tests::apply_refuses_ 2>&1 | tee "$RUN_EVIDENCE/apply.log"
grep -Eq '^test result: ok\. 2 passed; 0 failed' "$RUN_EVIDENCE/apply.log"
cd "$fixture/source"
name=apply_refuses_an_lfs_path_and_writes_nothing
rm -f ragon-rs/Cargo.toml
cargo test --manifest-path ragon-rs/automations-sched/Cargo.toml --test api "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/automation.log"
expect_cargo_pass "$RUN_EVIDENCE/automation.log" "$name"
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
node node_modules/electron/install.js >> "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/worktree.test.ts -t 'handoff preserves the source and branch' \
    --reporter=json --outputFile="$RUN_EVIDENCE/desktop.json"
check_vitest "$RUN_EVIDENCE/desktop.json" 1
finish_run
