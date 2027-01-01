#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# The CLI test holds a competing listener in a temporary fixture.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6975 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
copy_source ragon-rs
cat >"$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations", "automations-sched", "safegit"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
test_name=cli::tests::serve_keeps_management_available_and_retains_due_runs_until_runner_is_executable
cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --lib "$test_name" -- --exact \
    | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
