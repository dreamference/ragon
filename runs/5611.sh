#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl
# covers: where discovery finds no primary of a name, the hint is a login command with a whole https address that login takes.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5611 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    node::tests::manual_primary_hint_uses_full_named_url
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
