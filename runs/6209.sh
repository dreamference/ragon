#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux scope=shared kit=none tools=cargo
# Run script for tracker #6209: box removal keeps its manifest and fails when the haproxy purge fails.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6209 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source .
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
(cd "$fixture/source/ragon-rs" && cargo test --manifest-path remote-node/Cargo.toml --lib -- \
    --exact box_deploy::tests::remove_keeps_the_manifest_when_the_package_purge_fails \
    box_deploy::tests::remove_keeps_the_manifest_when_the_config_or_sshd_is_not_restored) 2>&1 |
    tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" box_deploy::tests::remove_keeps_the_manifest_when_the_package_purge_fails
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" box_deploy::tests::remove_keeps_the_manifest_when_the_config_or_sshd_is_not_restored
prepare_run_python || exit 1
cd "$fixture/source"
run_pytest 5 tests/test_remote_access.py::test_box_remove_fails_and_keeps_manifest_when_package_purge_fails \
    tests/test_remote_access.py::test_box_remove_keeps_manifest_when_a_restore_or_reload_fails
finish_run
