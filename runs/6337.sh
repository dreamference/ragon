#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail

result=FAIL
head=unknown
fixture=
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    if [[ -n "$fixture" ]]; then rm -rf -- "$fixture" || result=FAIL; fi
    printf 'RUN-RESULT issue=6337 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] && exit 0
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=$(git -C "$repo" rev-parse HEAD)
[[ "${RUN_ISSUE:-6337}" == 6337 && "${RUN_HEAD:-$head}" == "$head" ]]
fixture=$(mktemp -d)
git -C "$repo" archive "$head" ragon-rs contracts dreamference | tar -xf - -C "$fixture"
rm "$fixture/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
test=chat_repos::tests::first_live_repo_call_counts_without_charging_inherited_tokens
cargo test --manifest-path "$fixture/ragon-rs/web/Cargo.toml" --lib -j 4 "$test" -- --exact | tee "$fixture/test.log"
grep -qF "$test ... ok" "$fixture/test.log"
result=PASS
