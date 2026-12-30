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
    printf 'RUN-RESULT issue=6043 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [[ $rc != 0 ]]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
fixture=$(mktemp -d "${RUN_WORK_DIR:-${TMPDIR:-/tmp}}/ragon-6043.XXXXXXXX")
tar --exclude=target --exclude=node_modules --exclude=ragon-rs/Cargo.toml \
    -C "$repo" -cf - ragon-rs desktop | tar -xf - -C "$fixture"
name=a_pause_recorded_during_a_poll_survives_it
cargo test --manifest-path "$fixture/ragon-rs/chat/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test wechat_ilink "$name" -- --exact | tee "$fixture/test.log"
grep -Fxq "test $name ... ok" "$fixture/test.log"
