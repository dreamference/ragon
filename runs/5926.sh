#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared tools=cargo
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || rc=1; fi
    result=FAIL
    if [[ $rc == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=5926 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $rc != 0 ]]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d "${RUN_WORK_DIR:-${TMPDIR:-/tmp}}/ragon-5926.XXXXXXXX")
tar --exclude=target --exclude=node_modules --exclude=ragon-rs/Cargo.toml \
    -C "$repo" -cf - ragon-rs desktop | tar -xf - -C "$fixture"
for check in \
    signal:group_turns::tests::accepted_group_wait_announces_queue_and_keeps_reply_reference \
    chat:hub::tests::shared_group_turns_identify_distinct_members; do
    crate=${check%%:*}
    name=${check#*:}
    cargo test --manifest-path "$fixture/ragon-rs/$crate/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
        --lib "$name" -- --exact | tee "$fixture/test.log"
    grep -Fxq "test $name ... ok" "$fixture/test.log"
done
daemon_name=an_allowed_group_tag_is_answered_into_the_group_with_the_prefix_and_every_other_group_message_is_dropped_unstored
cargo test --manifest-path "$fixture/ragon-rs/signal/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test daemon "$daemon_name" -- --exact | tee "$fixture/test.log"
grep -Fxq "test $daemon_name ... ok" "$fixture/test.log"
