#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# Shared fixture for the configuration-save and configured-port proofs.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
issue=${1:?missing issue}
shift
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
(( $# > 0 )) || exit 1
"${RUN_PYTHON:-python3}" -m pytest -q --basetemp "$fixture/pytest" "$@" || exit 1
