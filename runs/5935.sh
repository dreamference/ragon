#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,cargo,cc,openssl
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5935 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"

status=0
run_pytest 5 --runxfail tests/test_swe_bench_node_identity.py || status=1
export_codex || exit 1
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$fixture/home"
mkdir "$HOME"
cd "$fixture/src/codex-rs"
if ! cargo test --release -j 6 --target-dir "$fixture/target" -p ragon-launcher --lib -- \
    auth::prove::tests:: \
    node::tests::a_primary_is_reached_at_its_door_while_its_model_port_is_closed \
    --include-ignored > "$RUN_EVIDENCE/cargo.log" 2>&1; then
    status=1
fi
tail -n 40 "$RUN_EVIDENCE/cargo.log"
if (( status != 0 )); then
    exit 1
fi
grep -Eq '^test result: ok\. 11 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/cargo.log"
finish_run
