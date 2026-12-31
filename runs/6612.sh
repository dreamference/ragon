#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo,python3
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
source "$RUN_REPO/runs/common.bash"
start_run 6612 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RAGON_TEST_PYTHON:-${RUN_PYTHON:-python3}}" -m pytest -q \
    tests/test_install_mac_node.py::test_reinstall_clears_interrupted_update_journal \
    | tee "$RUN_EVIDENCE/reinstall.log"
grep -Eq '^1 passed' "$RUN_EVIDENCE/reinstall.log"
if [ -z "${RAGON_TEST_WORKSPACE:-}" ]; then
    export_codex
    RAGON_TEST_WORKSPACE="$fixture/src/codex-rs"
fi
for source in mac_node_update uninstall_mac uninstall_mac_tests; do
    cmp "$RUN_REPO/ragon-rs/src/$source.rs" "$RAGON_TEST_WORKSPACE/ragon/src/$source.rs"
done
cd "$RAGON_TEST_WORKSPACE"
test=uninstall::mac::tests::uninstall_removes_an_interrupted_engine_update_journal
cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/uninstall.log"
expect_cargo_pass "$RUN_EVIDENCE/uninstall.log" "$test"
finish_run
