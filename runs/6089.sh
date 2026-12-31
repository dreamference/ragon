#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-6089}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
copy_source ragon-rs/update-rollback ragon-rs/watchdog/src/mac_acl.rs || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
name=machine::user_service_tests::per_user_agents_record_the_stable_client_path_across_two_updates
cargo test --locked --manifest-path "$fixture/source/ragon-rs/update-rollback/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/service-path.log"
expect_cargo_pass "$RUN_EVIDENCE/service-path.log" "$name"
prepare_run_python || exit 1
run_pytest 1 tests/test_update_rollback_packaging.py::test_both_per_user_service_writers_record_the_stable_launcher
finish_run
