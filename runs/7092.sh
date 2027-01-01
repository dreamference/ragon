#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7092 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/airgapped
manifest="$fixture/source/ragon-rs/airgapped/Cargo.toml"
cargo test --manifest-path "$manifest" -j "${CARGO_BUILD_JOBS:-4}" --test settings_lock \
    2>&1 | tee "$RUN_EVIDENCE/settings-lock.log"
expect_cargo_pass "$RUN_EVIDENCE/settings-lock.log" the_users_settings_file_is_held_by_one_at_a_time
finish_run
