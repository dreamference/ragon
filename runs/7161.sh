#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" RUN_ISSUE=7161
source "$RUN_REPO/runs/common.bash"
start_run 7161 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
export RAGON_RELEASE_GATE=1
export RAGON_BIN="${RAGON_BIN:-$HOME/.local/share/dreamference/ragon/bin/ragon}"
# Use the graph writer from the release's pinned-indexer setup and its packaged router.
export RAGON_TEST_CODEBASE_MEMORY="${RAGON_TEST_CODEBASE_MEMORY:-$HOME/.local/share/dreamference/ragon/bin/codebase-memory-mcp}"
export RAGON_TEST_CODE_BINARY="${RAGON_TEST_CODE_BINARY:-$HOME/.local/share/dreamference/ragon/bin/ragon-code}"
log="$RUN_EVIDENCE/workspace-search.log"
"$RUN_PYTHON" -m pytest -q -rs \
    tests/test_code_index_search.py::test_workspace_search_code_returns_a_real_index_hit \
    tests/test_code_index_session_built.py > "$log" 2>&1 ||
    { tail -n 35 "$log"; exit 1; }
grep -Eq '^2 passed, 1 xfailed in ' "$log"
finish_run
