#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6300 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cp -R "$RUN_REPO/ragon-rs/"{supervisor,airgapped,log,safegit,node-package,vectors} "$fixture/"
test=job_exec::tests::a_job_stage_does_not_inherit_git_repository_variables
cargo test --manifest-path "$fixture/supervisor/Cargo.toml" --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
finish_run
