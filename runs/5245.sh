#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=platform-specific kit=none tools=git,cargo,python3
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
trap 'if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
printf "RUN-RESULT issue=5245 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
[[ $result == PASS ]]' EXIT
[[ $(uname -s) == Linux ]] || exit 1
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
else
    fixture=$(mktemp -d "$repo/.5245.XXXXXX") || exit 1
    (cd "$repo" && PYTHONPATH=$repo "${PYTHON:-python3}" - "$fixture" <<'PYTHON'
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PYTHON
    ) || exit 1
    workspace=$fixture/codex-rs
fi
cmp "$repo/ragon-rs/tests/airgapped_command.rs" "$workspace/ragon/tests/airgapped_command.rs" || exit 1
cd "$workspace" || exit 1
name='/airgapped can check the seal with HOME under /tmp'
output=$(cargo test -p ragon-launcher --test airgapped_command -j "${CARGO_BUILD_JOBS:-4}" \
    -- --exact "$name" 2>&1)
code=$?
printf '%s\n' "$output" | tail -n 25
[[ $code == 0 ]] && grep -Fxq "test $name ... ok" <<< "$output" || exit 1
result=PASS
