#!/usr/bin/env bash
# Tracker #7156. The booked runner's deployed model reads three local browser fixtures.
# est_minutes=6 needs=model platform=linux scope=shared kit=required tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7156 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model'
require_linux
require_kit
: "${DREAMFERENCE_VLLM_HOST:?name the booked model endpoint}"
: "${RAGON_BROWSER_EXECUTABLE:?point to the verified Chromium executable}"
[[ $RAGON_BROWSER_EXECUTABLE == /* && -x $RAGON_BROWSER_EXECUTABLE ]]
ragon=$(linux_launcher)
unset DISPLAY WAYLAND_DISPLAY
export HOME="$fixture/home" CODEX_HOME="$fixture/home/.ragon"
mkdir -p -m 700 "$CODEX_HOME"
# Exec does not auto-declare desktop browser tools. Register the product's read-only MCP
# server in this disposable profile so it cannot use the user's browser or mutate a site.
"$RUN_PYTHON" - "$ragon" "$RAGON_BROWSER_EXECUTABLE" > "$CODEX_HOME/config.toml" <<'PYTHON'
import json
import sys

print("[features]\nbrowser_use = true\nbridge_browser = true")
print("[mcp_servers.ragon_browser]")
print(f"command = {json.dumps(sys.argv[1])}")
print('args = ["browser", "serve"]')
print('env_vars = ["HOME", "CODEX_HOME"]')
print("[mcp_servers.ragon_browser.env]")
print('RAGON_BROWSER_UNATTENDED_LOG = "1"')
print(f"RAGON_BROWSER_EXECUTABLE = {json.dumps(sys.argv[2])}")
PYTHON
cd "$RUN_REPO"
"$RUN_PYTHON" scripts/browser_eval.py --nightly-smoke --ragon-bin "$ragon" \
    --timeout 90 --out "$RUN_EVIDENCE/browser-smoke.json" \
    2>&1 | tee "$RUN_EVIDENCE/browser-smoke.log"
finish_run
