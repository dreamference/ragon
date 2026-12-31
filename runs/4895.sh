#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3.11
# covers: A remote remove --purge that fails keeps what a second run needs.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4895 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
export_codex || exit 1
cd "$fixture/source"
run_pytest 6 tests/test_remote_access.py::test_a_purge_that_fails_keeps_what_a_second_one_needs
cmp "$RUN_REPO/ragon-rs/src/remote_remove.rs" "$fixture/src/codex-rs/ragon/src/remote_remove.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
name=remote_join::primary::remove::tests::an_enrolled_windows_purge_can_retry_after_the_box_answers
log="$RUN_EVIDENCE/launcher.log"
cargo test --release -p ragon-launcher --lib -- "$name" --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
