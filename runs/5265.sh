#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
trap 'if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
printf "RUN-RESULT issue=5265 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
[[ $result == PASS ]]' EXIT
fixture=$(mktemp -d) || exit 1
cargo test --manifest-path "$repo/ragon-rs/airgapped/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" --no-run >"$fixture/build.log" 2>&1 || {
    tail -n 25 "$fixture/build.log"
    exit 1
}
export TMPDIR=$fixture
name=tests::a_policy_probe_starts_after_a_temporarily_unsettled_look
cargo test --manifest-path "$repo/ragon-rs/airgapped/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact >"$fixture/run.log" 2>&1
code=$?
tail -n 25 "$fixture/run.log"
[[ $code == 0 ]] && grep -q '^test result: ok[.] 1 passed;' "$fixture/run.log" || exit 1
result=PASS
