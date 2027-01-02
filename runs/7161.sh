#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared tools=git,python3.11,pytest
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" RUN_ISSUE=7161
source "$RUN_REPO/runs/common.bash"
start_run 7161 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
export RAGON_RELEASE_GATE=1
[[ $RUN_HEAD == "$(git rev-parse HEAD)" ]]
if [[ -n ${RUN_KIT:-} ]]; then
    require_kit
    RAGON_BIN="$RUN_KIT/bin/ragon"
    [[ -x $RAGON_BIN ]] || RAGON_BIN="$RUN_KIT/ragon"
    RAGON_TEST_CODE_BINARY="$(dirname "$RAGON_BIN")/ragon-code"
elif [[ ${GITHUB_ACTIONS:-} == true ]]; then
    : "${RAGON_BIN:?the release build must name its candidate launcher}"
    : "${RAGON_TEST_CODE_BINARY:?the release build must name its candidate router}"
else
    printf '%s\n' 'A candidate kit matching RUN_HEAD is required' >&2
    exit 1
fi
export RAGON_BIN RAGON_TEST_CODE_BINARY
# Use the graph writer from the release's pinned-indexer setup and its packaged router.
export RAGON_TEST_CODEBASE_MEMORY="${RAGON_TEST_CODEBASE_MEMORY:-$HOME/.local/share/dreamference/ragon/bin/codebase-memory-mcp}"
log="$RUN_EVIDENCE/workspace-search.log"
"$RUN_PYTHON" -m pytest -q -rs \
    tests/test_code_index_search.py::test_workspace_search_code_returns_a_real_index_hit \
    tests/test_code_index_session_built.py::test_packaged_exec_returns_code_def_to_the_model \
    tests/test_code_index_session_built.py::test_packaged_exec_reports_a_failing_helper_and_keeps_running > "$log" 2>&1 ||
    { tail -n 35 "$log"; exit 1; }
grep -Eq '^3 passed in ' "$log"
finish_run
