#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# A private loopback hub and disposable client home reproduce a restored-device conflict.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5798 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts dreamference
cd "$fixture/source"
rm ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
name=restored_device_rollout_reports_stable_divergence
cargo test --manifest-path ragon-rs/sync/Cargo.toml --test sync "$name" -- --exact | tee "$RUN_EVIDENCE/tests.log"
grep -Fq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
finish_run
