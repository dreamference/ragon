#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,mac scope=shared kit=none tools=python3.11,pytest,cargo,git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5919
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5919 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
(cd "$RUN_REPO" && "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_night_shift.py::test_a_shallow_clone_is_explained_when_the_node_refuses_it)
copy_source desktop
(cd "$fixture/source/desktop/electron" && install_js &&
    npm test -- src/git.test.ts -t '#5919' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json")
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#5919'
export_codex
(cd "$fixture/src/codex-rs" && cargo test --release -p ragon-launcher --lib night_send::tests::shallow_repo_is_explained_before_upload -- --exact) 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo-0.log" night_send::tests::shallow_repo_is_explained_before_upload
finish_run
