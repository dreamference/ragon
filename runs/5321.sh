#!/usr/bin/env bash
# Tracker #5321: a Mac node gives the name `hostname` prints, not the word "node". macOS only.
# est_minutes=5 needs=none platform=mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5321 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
copy_source ragon-rs || exit 1
# Without the launcher's manifest above it, which inherits from the Codex workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source/ragon-rs/supervisor"
# A login command has no exported HOSTNAME; with one the old code would pass.
env -u HOSTNAME CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" \
    cargo test -j 4 --lib on_a_mac_it_is_what_hostname_prints 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
grep -q 'test result: ok\. 1 passed' "$RUN_EVIDENCE/cargo.log" || exit 1
finish_run
