#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
# covers: Telegram albums reach the hub intact across interleaved albums, topics, failed polls and native stops.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6568}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6568 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The crate builds beside its neighbours, without the folder's workspace file.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
for name in \
    native_stops_only_flush_albums_on_their_own_route \
    a_captioned_album_is_one_question \
    interleaved_albums_of_one_chat_stay_whole \
    an_album_is_not_mixed_with_or_cut_by_another_topic \
    a_failed_poll_does_not_cut_an_album \
    a_stop_while_the_poll_retries_still_hands_on_the_album \
    a_slow_failed_poll_does_not_cut_an_album \
    telegram_turned_off_still_hands_on_the_held_album \
    a_stop_while_the_bot_is_asked_its_name_still_hands_on_the_album; do
    RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= cargo test --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" --test telegram \
        -j "${CARGO_BUILD_JOBS:-4}" \
        "$name" -- --exact \
        2>&1 | tee "$RUN_EVIDENCE/6568-$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/6568-$name.log" "$name"
done
finish_run
