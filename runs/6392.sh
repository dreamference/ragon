#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_ISSUE=6392
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    export RUN_EVIDENCE
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 6392 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
python=${RAGON_TEST_PYTHON:-${RUN_PYTHON:-python3}}
(cd "$RUN_REPO" && "$python" -m pytest -q -p no:cacheprovider \
    tests/test_admin_local_reads.py::test_alert_channels_keep_legacy_delivery_on_read_and_save)
copy_source ragon-rs contracts dreamference
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"} CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
test_name=admin::native_runner::tests::native_alert_settings_round_trip_nested_and_legacy_channels
cd "$fixture/source"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib "$test_name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/alerts.log"
expect_cargo_pass "$RUN_EVIDENCE/alerts.log" "$test_name"
finish_run
