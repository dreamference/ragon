#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5920
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5920 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs contracts specs scripts dreamference
rm -f "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/git.test.ts -t '#5920' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#5920'
cd ../ui
install_js
npm test -- src/ReviewPaneStage.test.tsx -t '#5920' --reporter=json --outputFile="$RUN_EVIDENCE/review.json"
expect_vitest_passes "$RUN_EVIDENCE/review.json" 3 '#5920'
cd "$fixture/source/ragon-rs/automations-runner"
cargo test -j8 --lib unborn_repo_ | tee "$RUN_EVIDENCE/automation.log"
grep -Eq '^test result: ok\. 2 passed; 0 failed; 0 ignored' "$RUN_EVIDENCE/automation.log"
cd ../web
cargo test -j8 --lib empty_forge_repository_requires_an_initial_commit | tee "$RUN_EVIDENCE/web.log"
expect_cargo_pass "$RUN_EVIDENCE/web.log" chat_repos::tests::empty_forge_repository_requires_an_initial_commit
finish_run
