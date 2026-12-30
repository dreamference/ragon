#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5839 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
launcher=${RAGON_E2E_RAGON:-}
if [[ -z $launcher ]]; then
    require_kit || exit 1
    launcher=$(linux_launcher) || exit 1
fi
"$RUN_PYTHON" - "$launcher" "$fixture" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys

launcher, directory = sys.argv[1:]
home = Path(directory)
thread = "11111111-aaaa-4bbb-8ccc-000000000001"
revert = "22222222-aaaa-4bbb-8ccc-000000000002"
ask = home / "ask"
folder = ask / "q-0123456789abcdef"
folder.mkdir(parents=True)
(folder / "photo.png").write_bytes(b"fixture")
(ask / thread).write_text(folder.name)
state = home / "web"
state.mkdir()
(state / "served-account.json").write_text('{"user_id":"u-7","username":"fixture"}')
day = home / "sessions/2031/05/03"
day.mkdir(parents=True)
for hour, ids, title in [("10", thread, "original"), ("11", f"{thread}_{revert}", "revised")]:
    timestamp = f"2031-05-03T{hour}:00:00Z"
    meta = {"type": "session_meta", "payload": {"id": thread, "timestamp": timestamp}}
    message = {"type": "response_item", "payload": {
        "type": "message", "role": "user", "content": [{"type": "input_text", "text": title}]
    }}
    (day / f"rollout-2031-05-03T{hour}-00-00-{ids}.jsonl").write_text(
        "\n".join(json.dumps(record, separators=(",", ":")) for record in (meta, message)) + "\n"
    )

def run(*args):
    return subprocess.check_output(
        [launcher, "threads", *args], env=dict(os.environ, HOME=directory, CODEX_HOME=directory),
        text=True, timeout=30
    )

listing = run("list", "--from", "web", "--json")
assert len(json.loads(listing)) == 1, listing
assert "revised" in listing and "original" not in listing, listing
shown = run("show", thread, "--json")
assert "photo.png" in shown and "revised" in shown, shown
PY
finish_run
