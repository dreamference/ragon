#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
# covers: a store other than the file ends the launcher's start, also in the build that Codex's own tests use, and in a
# release build that is compiled and started with their switch set.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5327 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
# As `ragon-admin codex test` builds it.
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
name=the_sign_in_store_is_the_file_whatever_is_configured
cargo test --profile ci-test -p ragon-launcher --test primary_proof -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
# The profile and settings of `ragon-admin codex build`, from a shell that has the switch.
for name in a_release_build_reads_no_other_store_with_the_switch_of_codex_tests a_release_build_binds_the_sign_in_with_the_switch_of_codex_tests; do
    cargo test --release -p ragon-launcher --test primary_proof -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/release.log"
    expect_cargo_pass "$RUN_EVIDENCE/release.log" "$name"
done
finish_run
