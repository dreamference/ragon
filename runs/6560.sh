#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo,python3
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
other=
trap 'if [[ -n $other ]]; then kill "$other"; wait "$other"; fi 2>/dev/null
if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
printf "RUN-RESULT issue=6560 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
[[ $result == PASS ]]' EXIT
# Keep the nested telemetry socket path short even in a deeply staged checkout.
fixture=$(mktemp -d /tmp/ragon-6560.XXXXXX) || exit 1
mkdir "$fixture/tmp" || exit 1
# RUN_EXPORT names an export that is already built, for release as the build makes it.
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
else
    (cd "$repo" && PYTHONPATH=$repo "${PYTHON:-python3}" - "$fixture/export" <<'PYTHON'
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PYTHON
    ) || exit 1
    workspace=$fixture/export/codex-rs
fi
for file in test_home.rs airgapped/tests/support/quiet_folder.rs src/turn_trace.rs web/tests/server.rs; do
    cmp "$repo/ragon-rs/$file" "$workspace/ragon/$file" || exit 1
done
launcher=(${RUN_EXPORT:+--release} --manifest-path "$workspace/Cargo.toml" -p ragon-launcher --lib)
web=(${RUN_EXPORT:+--release} --manifest-path "$workspace/Cargo.toml" -p ragon-web-server --test server)
# Built before TMPDIR is set: a compiler cache that starts here would keep a folder that goes away.
cargo test "${launcher[@]}" --no-run -j "${CARGO_BUILD_JOBS:-4}" || exit 1
cargo test "${web[@]}" --no-run -j "${CARGO_BUILD_JOBS:-4}" || exit 1
export TMPDIR=$fixture/tmp
# Runs one test of a crate by its whole name: run NAME CARGO-ARGUMENT...
run() {
    local name=$1 log=$fixture/run.log
    shift
    cargo test "$@" -j "${CARGO_BUILD_JOBS:-4}" -- --exact "$name" > "$log" 2>&1
    local code=$?
    tail -n 25 "$log"
    # A name that matches no test passes too: this one has to have run.
    [[ $code == 0 ]] && grep -Fxq "test $name ... ok" "$log"
}
all() {
    for name in \
        turn_trace::tests::only_a_turn_whose_folder_was_never_air_gapped_says_that_it_may_leave \
        turn_trace::tests::a_user_level_air_gap_that_came_and_went_in_a_turn_keeps_the_turn_local \
        turn_trace::tests::a_turn_whose_look_does_not_settle_stays_local \
        turn_trace::tests::a_busy_temporary_folder_keeps_no_open_turn_from_its_mark; do
        run "$name" "${launcher[@]}" || return 1
    done
    for name in \
        only_a_turn_in_a_known_folder_without_the_air_gap_says_that_it_may_leave \
        a_busy_temporary_folder_keeps_no_page_turn_from_its_mark; do
        run "$name" "${web[@]}" || return 1
    done
}
all || exit 1
# Another program that makes and removes a folder in the temporary folder, and never pauses.
"${PYTHON:-python3}" - "$TMPDIR/other" <<'PYTHON' &
import os
import sys

while True:
    os.mkdir(sys.argv[1])
    os.rmdir(sys.argv[1])
PYTHON
other=$!
for round in {1..3}; do
    all || { echo "round $round beside the busy program failed"; exit 1; }
    kill -0 "$other" || { echo "the other program ended"; exit 1; }
done
result=PASS
