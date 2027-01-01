#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo,python3
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
others=()
trap 'for pid in ${others[@]+"${others[@]}"}; do kill "$pid"; wait "$pid"; done 2>/dev/null
if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
printf "RUN-RESULT issue=6560 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
[[ $result == PASS ]]' EXIT
# Keep the nested telemetry socket path short even in a deeply staged checkout.
fixture=$(mktemp -d /tmp/ragon-6560.XXXXXX) || exit 1
mkdir "$fixture/tmp" || exit 1
export TMPDIR=$fixture/tmp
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
cmp "$repo/ragon-rs/src/turn_trace.rs" "$workspace/ragon/src/turn_trace.rs" || exit 1
cd "$workspace" || exit 1
name=turn_trace::tests::only_a_turn_whose_folder_was_never_air_gapped_says_that_it_may_leave
run() {
    local log=$fixture/run.log
    cargo test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact > "$log" 2>&1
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
for round in {1..30}; do
    run || { echo "round $round on a busy machine failed"; exit 1; }
done
result=PASS
