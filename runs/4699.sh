#!/usr/bin/env bash
# est_minutes=45 needs=none platform=windows scope=platform-specific kit=none tools=cargo
# covers: an integration test on Windows tries no import into the trust store of the account it runs as. It runs in the Bash of Git for Windows.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4699 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    an_integration_test_imports_nothing_into_the_accounts_root_store
)
cargo test --release -p ragon-launcher --test trust_import_windows -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
