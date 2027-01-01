#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux kit=linux tools=node,npm,python3.11
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-5127}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 5127 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux

if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    RAGON_E2E_RAGON=$(linux_launcher)
fi
export RAGON_E2E_RAGON RAGON_E2E_REQUIRE=1
if [[ -z ${RAGON_E2E_PLAYWRIGHT_DIR:-} ]]; then
    RAGON_E2E_PLAYWRIGHT_DIR="$fixture/playwright"
    export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
    npm install --ignore-scripts --prefix "$RAGON_E2E_PLAYWRIGHT_DIR" --no-audit --no-fund playwright@1.63.0
    "$RAGON_E2E_PLAYWRIGHT_DIR/node_modules/.bin/playwright" install chromium
fi
export RAGON_E2E_PLAYWRIGHT_DIR
cd "$RUN_REPO"
if [[ -z ${RUN_PROVISIONED_PYTHON:-} ]]; then
    prepare_run_python
fi
run_pytest 1 'tests/test_settings_page_browser.py::test_settings_switches_reach_config_toml_and_survive_a_reload[long-pytest-path]'
finish_run
