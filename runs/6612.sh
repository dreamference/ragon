#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
source "$RUN_REPO/runs/common.bash"
start_run 6612 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
prepare_run_python
run_pytest 3 tests/test_install_mac_node.py::test_reinstall_clears_interrupted_update_journal \
    tests/test_install_mac_node.py::test_a_reinstall_that_replaced_ragon_and_then_failed_clears_the_update_journal
if [ -z "${RAGON_TEST_WORKSPACE:-}" ]; then
    export_codex
    RAGON_TEST_WORKSPACE="$fixture/src/codex-rs"
fi
for source in mac_node_update uninstall_mac uninstall_mac_tests; do
    cmp "$RUN_REPO/ragon-rs/src/$source.rs" "$RAGON_TEST_WORKSPACE/ragon/src/$source.rs"
done
cd "$RAGON_TEST_WORKSPACE"
for test in uninstall::mac::tests::uninstall_removes_an_interrupted_engine_update_journal \
    mac_node_update::tests::the_update_journal_is_not_writable_by_others; do
    cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher --lib "$test" -- --exact \
        2>&1 | tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$test"
done
finish_run
