#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
# covers: remote status gives the lifetime of the certificate its line names.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4894 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
export_codex || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_remote_access.py::test_status_gives_the_days_of_the_relay_certificate_it_names
cmp "$RUN_REPO/ragon-rs/src/remote_primary.rs" "$fixture/src/codex-rs/ragon/src/remote_primary.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-launcher --lib status_gives_the_days_of_the_relay_certificate_it_names 2>&1 | tee "$RUN_EVIDENCE/4894.log"
grep -Eq '^test .*::status_gives_the_days_of_the_relay_certificate_it_names \.\.\. ok$' "$RUN_EVIDENCE/4894.log"
finish_run
