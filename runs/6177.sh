#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
# Run script for tracker #6177: a first CA setup that fails to publish the certificate leaves no key behind.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6177 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts dreamference
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
(cd "$fixture/source/ragon-rs" && cargo test --manifest-path remote-node/Cargo.toml --lib -- \
    --exact ca::tests::empty_ca_certificate_is_not_left_behind_or_recovers_on_setup \
    ca::tests::an_existing_damaged_ca_certificate_is_remade_only_while_nothing_was_issued) 2>&1 |
    tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" ca::tests::empty_ca_certificate_is_not_left_behind_or_recovers_on_setup
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" ca::tests::an_existing_damaged_ca_certificate_is_remade_only_while_nothing_was_issued
finish_run
