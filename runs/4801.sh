#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
issue=${1:-4801}
shift || true
fixture=
finish() {
    local status=$? result=FAIL
    if [[ -n "$fixture" ]]; then rm -rf -- "$fixture"; fi
    if (( status == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' \
        "$issue" "$result" "$platform" "$head"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

fixture=$(mktemp -d)
mkdir "$fixture/home"
export HOME="$fixture/home"
unset DREAMFERENCE_CONFIG_PATH DREAMFERENCE_VLLM_HOST DREAMFERENCE_MODEL \
    DREAMFERENCE_DIFFUSION_MODEL DREAMFERENCE_DRAFT_MODEL DREAMFERENCE_SPECULATIVE_TOKENS \
    DREAMFERENCE_AGENT DREAMFERENCE_RUNNER HF_TOKEN DREAMFERENCE_HF_TOKEN \
    DREAMFERENCE_SERVER_ENGINE DREAMFERENCE_USE_TENSORIZER DREAMFERENCE_RAGON_GMAIL \
    DREAMFERENCE_RAGON_COMPACTION_LEDGER DREAMFERENCE_RAGON_AIRGAPPED RAGON_LOG \
    DREAMFERENCE_RAGON_PROMPT DREAMFERENCE_RAGON_REFINE DREAMFERENCE_RAGON_REFINE_VERSION
if (( $# == 0 )); then
    set -- tests/test_cli_controller_inspect_streams.py::test_status_uses_the_selected_config
fi
"${RUN_PYTHON:-python3}" -m pytest -q --basetemp "$fixture/pytest" "$@"
