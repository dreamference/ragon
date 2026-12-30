#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,mac scope=shared kit=none tools=python3.11,pytest,cargo,git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5918
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5918 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
(cd "$RUN_REPO" && "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_night_shift_best_of_n.py -k test_a_missing_git_identity_refuses_before_any_attempt)
copy_source desktop
(cd "$fixture/source/desktop/electron" && install_js &&
    npm test -- src/worktree.test.ts src/handoff.test.ts -t '#5918' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json")
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 2 '#5918'
export_codex
(cd "$fixture/src/codex-rs" && cargo test --release -p ragon-launcher --lib night_run::tests::missing_local_git_identity_refuses_before_attempts -- --exact) 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo-0.log" night_run::tests::missing_local_git_identity_refuses_before_attempts
finish_run
