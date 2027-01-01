#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo,python3
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
trap 'if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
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
cargo test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact || exit 1
result=PASS
