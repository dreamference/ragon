#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared
# Bug #4769: a sign-in at a second primary keeps the sign-in an old one-entry auth.json holds.
# Runs the kit's ragon against a stand-in primary on loopback, in homes of its own.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4769 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
ragon="$RUN_KIT/bin/ragon"
if [[ ! -x $ragon ]]; then
    ragon="$RUN_KIT/ragon"
fi

python3 - "$ragon" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/sign-in.log"
import base64
import json
import os
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def token(org):
    claims = {"preferred_username": "ann", "https://ragon.dev/auth": {"org": org}}
    return f"e30.{base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip('=')}.sig"


class Primary(BaseHTTPRequestHandler):
    """A primary with accounts, whose id is `second`."""

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        info = {
            "node_id": "second", "node_name": "box", "primary_id": "second",
            "primary_name": "box", "accounts": True,
        }  # fmt: skip
        self.answer(*((200, info) if self.path == "/ragon/v1/info" else (404, {})))

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        tokens = {"id_token": token("second"), "access_token": "at-2", "refresh_token": "rt-2"}
        self.answer(*((200, tokens) if self.path == "/oauth/token" else (404, {})))

    def log_message(self, *args):
        pass


ragon = sys.argv[1]
server = ThreadingHTTPServer(("127.0.0.1", 0), Primary)
threading.Thread(target=server.serve_forever, daemon=True).start()
tokens = {"id_token": token("first"), "access_token": "at-1", "refresh_token": "rt-1", "account_id": "a"}
OF_FIRST = {"auth_mode": "chatgpt", "OPENAI_API_KEY": None, "tokens": tokens, "last_refresh": "2026-12-01T00:00:00Z"}
KEY = {"auth_mode": "apikey", "OPENAI_API_KEY": "key-of-no-primary"}
SIGN_IN = ["login", "--username", "ann", "--password-stdin"]
CASES = [
    ("sign-in", OF_FIRST, "first", SIGN_IN, True),
    ("sign-in over an API key", KEY, None, SIGN_IN, True),
    # Codex's own part of these two edits the file the launcher prepared.
    ("device sign-in that fails", OF_FIRST, "first", ["login", "--device-auth"], False),
    ("logout", OF_FIRST, "first", ["logout"], False),
]
failed = False
for name, old, key, command, signed_in in CASES:
    with tempfile.TemporaryDirectory(prefix="ragon-4769-") as home:
        codex_home = Path(home, ".ragon")
        codex_home.mkdir()
        file = codex_home / "auth.json"
        file.write_text(json.dumps(old))
        env = {k: v for k, v in os.environ.items() if not k.startswith(("RAGON", "CODEX", "DREAMFERENCE", "OPENAI"))}
        env |= {"HOME": home, "CODEX_HOME": str(codex_home)}
        env["DREAMFERENCE_VLLM_HOST"] = f"http://127.0.0.1:{server.server_port}"
        done = subprocess.run([ragon, *command], input="right\n", env=env, cwd=home, text=True, capture_output=True, timeout=60)
        saved = json.loads(file.read_text()) if file.exists() else {}
        entries = saved.get("entries", {})
        kept = entries.get(key) if key else saved.get("unowned")
        good = kept == old and saved.get("active") == "second" and ("second" in entries) == signed_in
        good = good and (done.returncode == 0 or not signed_in)
        print(f"{'ok' if good else 'LOST'}: {name}: exit {done.returncode}, entries {sorted(entries)}, active {saved.get('active')}")
        if not good:
            failed = True
            print((done.stdout + done.stderr)[-1500:])
sys.exit(failed)
PY
finish_run
