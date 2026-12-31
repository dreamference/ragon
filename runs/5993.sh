#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=cargo,python3.11
# #5993: print mode's own preparation, with -C naming another trusted project.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5993 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export RUSTC_WRAPPER= CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
name=compat_print::tests::print_expands_the_selected_projects_command
cargo test -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name" || exit 1
finish_run
