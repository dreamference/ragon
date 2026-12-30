#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5736 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

test_name=uninstall::tests::windows_per_user_uninstall_keeps_primary_watchdog
if [[ -n ${RUN_LAUNCHER_TEST_BIN:-} ]]; then
    "$RUN_LAUNCHER_TEST_BIN" --exact "$test_name" | tee "$RUN_EVIDENCE/tests.log"
else
    export_codex || exit 1
    cd "$fixture/src/codex-rs"
    cargo test --release -p ragon-launcher --lib "$test_name" -- --exact | tee "$RUN_EVIDENCE/tests.log"
fi
grep -Fxq "test $test_name ... ok" "$RUN_EVIDENCE/tests.log"
finish_run
