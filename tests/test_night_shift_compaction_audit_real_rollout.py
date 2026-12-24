"""The compaction audit reads a rollout the built `ragon` really wrote (tracker #49).

`ragon exec` runs against a scripted `/v1/responses`: the "model" runs a command that changes a
file and fails, reports a context nearly full, and then writes a summary that names the file but
omits the failure. Codex compacts and writes the rollout; the audit must find the compaction and
report both the retained file and the lost failure. `RAGON_BIN`
points at a build that is not installed yet; with `RAGON_RELEASE_GATE=1` a missing one fails.
"""

import json
import os
import shutil
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.night_shift import NightShiftCompactionAudit
from tests.built_ragon import built_here

MODEL = "stand-in/compact-model"
SUMMARY = "## Handoff\nCreated util.py."

pytestmark = [
    pytest.mark.installed_binary,
    built_here(shutil.which("ragon")),
    pytest.mark.skipif(sys.platform == "win32", reason="the scripted command is POSIX shell"),
]


def _binary() -> str:
    found = os.environ.get("RAGON_BIN") or shutil.which("ragon")
    if found:
        return found
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN) was given")
    pytest.skip("no ragon binary: set RAGON_BIN")


def message(text: str) -> dict:
    content = [{"type": "output_text", "text": text, "annotations": []}]
    return {"type": "message", "id": "msg_1", "role": "assistant", "content": content}


class Model(BaseHTTPRequestHandler):
    """A write, then a failing command with a nearly full context, the summary, then "done"."""

    requests: ClassVar[int] = 0

    def log_message(self, *args):
        pass

    def do_GET(self):
        entry = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        body = json.dumps({"object": "list", "data": [entry]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        Model.requests += 1
        # The failing command must not name util.py, or a summary that keeps the file keeps it too.
        commands = ["echo 'x = 1' > util.py", "python3 -c 'raise AssertionError(\"boom\")'"]
        number = Model.requests
        if number <= len(commands):
            item = {
                "type": "function_call",
                "id": f"fc_{number}",
                "call_id": f"call_{number}",
                "name": "exec_command",
                "arguments": json.dumps({"cmd": commands[number - 1]}),
            }
        else:
            item = message(SUMMARY if number == len(commands) + 1 else "done")
        used = 62000 if number == len(commands) else 100
        usage = {
            "input_tokens": used,
            "output_tokens": 5,
            "total_tokens": used + 5,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        done = {"id": f"resp_{Model.requests}", "status": "completed", "usage": usage}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in (
            {"type": "response.created", "response": {"id": done["id"]}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": done},
        ):
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())


@pytest.fixture
def real_sessions(tmp_path: Path) -> Path:
    binary = _binary()
    Model.requests = 0
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    home, work = tmp_path / "home", tmp_path / "work"
    (home / ".ragon").mkdir(parents=True)
    work.mkdir()
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{httpd.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(tmp_path / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
    }
    try:
        result = subprocess.run(
            [binary, "exec", "--skip-git-repo-check", "-s", "danger-full-access", "Change util.py"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
            stdin=subprocess.DEVNULL,
            check=False,
        )
    finally:
        httpd.shutdown()
        httpd.server_close()
    assert result.returncode == 0, result.stderr[-3000:]
    assert (work / "util.py").exists(), "the scripted command did not run"

    return home / ".ragon" / "sessions"


def _assert_compaction_report(report: list[str]) -> None:
    assert report, "the audit found no compaction in the rollout ragon wrote"
    assert report[0].startswith("1 compaction(s) in 1 session(s)")
    assert "files changed: 1 of 1" in report[0], "the audit missed the retained file"
    assert "failed commands: 0 of 1" in report[0]
    losses = "\n".join(report[1:])
    assert "failed commands lost:" in losses
    assert "files changed lost:" not in losses


def test_the_audit_reports_what_a_real_compaction_kept_and_lost(real_sessions, tmp_path):
    _assert_compaction_report(NightShiftCompactionAudit.run(real_sessions, tmp_path / "night"))


@pytest.mark.parametrize(
    ("field", "failure"),
    [
        ("message", "the audit missed the retained file"),
        ("type", "the audit found no compaction"),
    ],
)
def test_the_report_assertions_detect_compaction_schema_changes(
    real_sessions: Path, tmp_path: Path, field: str, failure: str
) -> None:
    (rollout,) = real_sessions.rglob("rollout-*.jsonl")
    records = [json.loads(line) for line in rollout.read_text(encoding="utf-8").splitlines()]
    (record,) = (record for record in records if record["type"] == "compacted")
    if field == "message":
        payload = record["payload"]
        payload["summary"] = payload.pop("message")
    else:
        record["type"] = "compaction"
    rollout.write_text("".join(json.dumps(record) + "\n" for record in records), encoding="utf-8")

    report = NightShiftCompactionAudit.run(real_sessions, tmp_path / "night")
    with pytest.raises(AssertionError, match=failure):
        _assert_compaction_report(report)
