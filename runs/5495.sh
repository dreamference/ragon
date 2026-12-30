#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl
# covers: ragon logout reports a sign-in that was made while it ran, leaves it as it is and exits with 1; with no sign-in left it still succeeds.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5495 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    logout_reports_a_concurrent_sign_in_instead_of_success
)
cargo test --release -p ragon-launcher --test auth_commands -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
