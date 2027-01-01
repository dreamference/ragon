#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3.11,node,npm
# covers: First import from a linked home, isolated unreadable databases and deferred notices.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6556 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
export_codex
for module in home migrated_rollouts; do
    cmp "$RUN_REPO/ragon-rs/src/$module.rs" "$fixture/src/codex-rs/ragon/src/$module.rs"
done
(
    cd "$fixture/src/codex-rs"
    cargo test --release -p ragon-launcher --lib -- 'home::' 2>&1 | tee "$RUN_EVIDENCE/launcher.log"
)
for test in rebases_sessions_from_a_linked_home keeps_healthy_databases_and_files \
    leaves_linked_databases_in_the_old_home failure_is_repeated_once_with_a_terminal; do
    grep -Fxq "test home::tests::first_import_$test ... ok" "$RUN_EVIDENCE/launcher.log"
done
(
    cd "$fixture/source/desktop/electron"
    install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
    npm test -- src/bridge.test.ts --reporter=json --outputFile="$RUN_EVIDENCE/desktop.json"
)
expect_vitest_passes "$RUN_EVIDENCE/desktop.json" 23
finish_run
