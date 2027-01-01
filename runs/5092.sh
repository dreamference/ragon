#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
others=()
trap 'for pid in ${others[@]+"${others[@]}"}; do kill "$pid"; wait "$pid"; done 2>/dev/null
if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
printf "RUN-RESULT issue=5092 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
[[ $result == PASS ]]' EXIT
fixture=$(mktemp -d) || exit 1
mkdir "$fixture/tmp" || exit 1
name=tests::an_ordinary_session_is_open_where_every_file_has_a_name
# Built before TMPDIR is set: a compiler cache that starts here would keep a folder that goes away.
cargo test --manifest-path "$repo/ragon-rs/airgapped/Cargo.toml" --lib --no-run \
    -j "${CARGO_BUILD_JOBS:-4}" || exit 1
export TMPDIR=$fixture/tmp
run() {
    local log=$fixture/run.log
    cargo test --manifest-path "$repo/ragon-rs/airgapped/Cargo.toml" --lib \
        -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact > "$log" 2>&1
    local code=$?
    tail -n 25 "$log"
    # A name that matches no test passes too: one test has to have run.
    [[ $code == 0 ]] && grep -q "^test result: ok. 1 passed" "$log"
}
run || exit 1
# Other programs that make and remove folders in the temporary folder, as on a busy machine.
for i in 1 2 3 4; do
    while :; do mkdir "$TMPDIR/other-$i"; rmdir "$TMPDIR/other-$i"; done 2>/dev/null &
    others+=($!)
done
# The test looks 400 times, so that one run meets looks that stay unsettled.
run || { echo "the run on a busy machine failed"; exit 1; }
result=PASS
