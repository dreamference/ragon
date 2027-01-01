#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,jq,python3.11
set -euo pipefail

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}"
if [[ -z ${RUN_PYTHON:-} && -x "$RUN_REPO/.venv/bin/python" ]]; then
    export RUN_PYTHON="$RUN_REPO/.venv/bin/python"
fi
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=7002 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
source "$RUN_REPO/runs/common.bash"

own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE="$own_evidence"
fi
cleanup_run() { [[ -z $own_evidence ]] || rm -rf -- "$own_evidence"; }
start_run 7002 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, yaml, dreamference' >/dev/null 2>&1; then
    prepare_run_python
fi
run_pytest 1 tests/test_release_notes.py::test_candidate_identity_rejects_missing_translations
finish_run
