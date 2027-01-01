#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared tools=python3.11,cargo
# covers: A messenger on a secondary node is refused there and answered on the primary, through the built ragon and ragon-signal and the chat crate's own entry.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6871 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
# The launcher asks for the role before the crate does, so only the crate's own entry shows the order there.
copy_source ragon-rs || exit 1
# The crate builds by itself only outside the workspace of the Codex export.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
name=every_messenger_setup_is_refused_with_the_primarys_name
log=$RUN_EVIDENCE/chat.log
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" \
    --test secondary_messengers "$name" -- --exact > "$log" 2>&1 || { tail -n 30 "$log"; exit 1; }
expect_cargo_pass "$log" "$name" || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 3 tests/test_messenger_secondary.py -k "not left_on" || exit 1
finish_run
