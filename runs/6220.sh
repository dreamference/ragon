#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=platform-specific kit=none tools=pytest,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6220 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    'tests/test_night_shift_migrate.py::test_lock_held_uses_mountinfo_device_on_btrfs_subvolume'
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
name=host::lock_tests::lock_held_matches_mountinfo_device_when_st_dev_differs_on_btrfs
cargo test --release --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --lib \
    -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/sched.log"
expect_cargo_pass "$RUN_EVIDENCE/sched.log" "$name"
finish_run
