#!/usr/bin/env bash
# est_minutes=1
# needs=none
# platform=linux
# scope=shared
# kit=none
# Runs the real `ragon-admin run check --agent continue` in a disposable home against a stub model
# server and a stub `code`. The system stops every file at 256 KiB, so writing the 1 MiB settings
# fails midway. The settings must survive that, and the same command must succeed without the limit.
set -u
cd "$(dirname "$0")/.." || exit 1
head=${RUN_HEAD:-$(git rev-parse HEAD)} || exit 1
platform=${RUN_PLATFORM:-$(uname -s)}
python=${PYTHON:-python3}
[ -n "${PYTHON:-}" ] || [ ! -x .venv/bin/python ] || python=$PWD/.venv/bin/python
work=$(mktemp -d) || exit 1
server=
result=FAIL
finish() {
    [ -z "$server" ] || kill "$server" 2>/dev/null
    rm -rf "$work"
    printf 'RUN-RESULT issue=4825 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [ "$result" = PASS ] && exit 0
    exit 1
}
trap finish EXIT
fail() { echo "FAIL: $1"; exit 1; }

mkdir -p "$work/home/.continue" "$work/bin" "$work/project"
config=$work/home/.continue/config.json
"$python" - "$config" <<'PY' || fail "fixture"
import json, sys
with open(sys.argv[1], "w", encoding="utf-8") as handle:
    json.dump({"models": [{"title": "old"}], "userKey": "k" * 1048576}, handle)
PY
cp "$config" "$work/before.json"
printf '#!/bin/sh\n[ "$1" = --list-extensions ] && echo Continue.continue\nexit 0\n' >"$work/bin/code"
chmod +x "$work/bin/code"

cat >"$work/server.py" <<'PY'
import json, os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer


class Stub(BaseHTTPRequestHandler):
    def answer(self, body):
        payload = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.answer({"object": "list", "data": [{"id": "stub-model", "object": "model"}]})

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.answer({"choices": [{"message": {"role": "assistant", "content": "ok"}}]})

    def log_message(self, *args):
        pass


server = HTTPServer(("127.0.0.1", 0), Stub)
with open(sys.argv[1] + ".new", "w") as handle:
    handle.write(str(server.server_port))
os.rename(sys.argv[1] + ".new", sys.argv[1])
server.serve_forever()
PY
"$python" "$work/server.py" "$work/port" &
server=$!
for _ in $(seq 100); do [ -s "$work/port" ] && break; sleep 0.1; done
[ -s "$work/port" ] || fail "stub server"

repo=$PWD
# LIMIT is the largest file in bytes, or "none".
launch() {
    (cd "$work/project" && LIMIT=$1 HOME=$work/home XDG_CONFIG_HOME=$work/home/.config \
        PATH="$work/bin:$PATH" PYTHONPATH=$repo PYTHONDONTWRITEBYTECODE=1 \
        DREAMFERENCE_VLLM_HOST="http://127.0.0.1:$(cat "$work/port")" "$python" -c '
import os, resource, sys
if os.environ["LIMIT"] != "none":
    hard = resource.getrlimit(resource.RLIMIT_FSIZE)[1]
    resource.setrlimit(resource.RLIMIT_FSIZE, (int(os.environ["LIMIT"]), hard))
from dreamference.cli import main
sys.argv = ["ragon-admin", "run", "check", "--agent", "continue"]
sys.exit(main())
') >"$work/out" 2>&1
}

launch 262144 && { tail -n 20 "$work/out"; fail "the limited write did not fail"; }
grep -q "File too large" "$work/out" || { tail -n 20 "$work/out"; fail "it failed for another reason"; }
cmp "$config" "$work/before.json" || fail "the settings were damaged ($(wc -c <"$config") bytes left)"
[ "$(ls -A "$work/home/.continue")" = config.json ] || fail "a temporary file was left behind"
echo "ok: the settings survive a failed write"

launch none || { tail -n 20 "$work/out"; fail "the command fails without the limit"; }
"$python" - "$config" <<'PY' || fail "the new settings are wrong"
import json, sys
with open(sys.argv[1], encoding="utf-8") as handle:
    data = json.load(handle)
assert data["userKey"] == "k" * 1048576
assert data["models"][0]["model"] == "stub-model"
PY
echo "ok: the settings are updated when there is room"
result=PASS
