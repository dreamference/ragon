#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,tar,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5995 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/supervisor ragon-rs/airgapped ragon-rs/log ragon-rs/safegit ragon-rs/node-package ragon-rs/telemetry-store ragon-rs/vectors/logging \
    ragon-rs/vectors/advisor/windows-node-memory.json ragon-rs/vectors/node-state-folder.json \
    | tar -xf - -C "$fixture"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
mkdir "$fixture/home"
export HOME="$fixture/home" USERPROFILE="$fixture/home"
unset DREAMFERENCE_CONFIG_PATH
cd "$fixture"
for test in a_second_supervisor_cannot_open_an_owned_state_directory \
            stop_waits_for_a_live_supervisor_during_model_adoption; do
    cargo test --manifest-path ragon-rs/supervisor/Cargo.toml --test drills "$test" -- --exact \
        2>&1 | tee "$RUN_EVIDENCE/$test.log"
    grep -q 'test result: ok. 1 passed;' "$RUN_EVIDENCE/$test.log"
done
finish_run
