#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none
# covers: Isolated Matrix members exercising the HTTP state and private-delivery paths.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 1285 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux || exit 1
printf '%s\n' 'Not shown: a real homeserver with separate accounts, and an invitation during a private answer there (#5014).'
export CARGO_TARGET_DIR="$fixture/target" CARGO_BUILD_JOBS=4
copy_source ragon-rs
# The chat crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
manifest="$fixture/source/ragon-rs/chat/Cargo.toml"
for case in a_private_message_is_not_read_while_somebody_else_is_invited \
    who_reads_a_room_is_checked_before_every_message \
    nothing_private_is_sent_where_somebody_else_can_read_it; do
    log="$RUN_EVIDENCE/$case.log"
    cargo test --manifest-path "$manifest" --test matrix "$case" -- --exact > "$log" 2>&1
    expect_cargo_pass "$log" "$case" || exit 1
done
finish_run
