#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac scope=platform-specific tools=python3
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_ISSUE=6444
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    export RUN_EVIDENCE
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 6444 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_kit
launcher="$RUN_KIT/bin/ragon"
[[ -x $launcher ]] || launcher="$RUN_KIT/ragon"
test -x "$launcher"
python3 - "$launcher" "$fixture/home" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys

launcher, home_arg = sys.argv[1:]
home = Path(home_arg)
config = home / ".config" / "dreamference"
config.mkdir(parents=True)
(config / "node-advertise.json").write_text('{"port":0}', encoding="utf-8")
env = dict(os.environ, HOME=str(home), USERPROFILE=str(home), CODEX_HOME=str(home / ".ragon"))
version = subprocess.check_output([launcher, "--version"], env=env, text=True, timeout=30)
display = version.strip().split()[-1]
assert "+g" in display, "Use a candidate kit built with RAGON_DISPLAY_VERSION"
request = json.dumps({"action": "dashboard.summary", "inputs": {}}) + "\n"
answer = subprocess.run(
    [launcher, "admin-exec", "--read-worker"], input=request, env=env,
    capture_output=True, text=True, timeout=30, check=True,
)
ready, dashboard = map(json.loads, answer.stdout.splitlines())
assert ready["ready"] and dashboard["ok"], dashboard
assert dashboard["fields"]["version"] == display, dashboard
PY
finish_run
