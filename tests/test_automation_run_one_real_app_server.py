"""`ragon automations run-one` drives the real `ragon app-server` (audit row 153).

The runner's own tests answer from an in-memory stub that accepts any `thread/start` and
`turn/start` parameters. Here the shipped runner starts the installed `ragon app-server` as a
child, against a model server on a free loopback port, in a throwaway CODEX_HOME and a
throwaway git repository. The run only reaches Done when the real app-server accepted the
runner's `thread/start` (dynamic tools, thread source) and `turn/start` (trigger, additional
context), and what the model was sent shows what the app-server did with them.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
MODEL = "stand-in/automation-model"
PROMPT = "Check the repository and say pong."

# The runner starts the app-server in a `systemd-run --user --scope`: Linux only. The POSIX-only
# setup (pwd, getuid) lives inside the test, so collection works on every platform.
pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(
        sys.platform != "linux", reason="the runner scopes the app-server with systemd-run"
    ),
]


GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"


@pytest.fixture(autouse=True)
def _need_built_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        message = f"no built ragon at {RAGON}"
        if GATE:
            pytest.fail(message)
        pytest.skip(message)


def event(kind: str, **fields) -> bytes:
    return f"data: {json.dumps({'type': kind, **fields})}\n\n".encode()


class StandIn(BaseHTTPRequestHandler):
    bodies: ClassVar[list[dict]] = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        body = json.dumps(
            {
                "object": "list",
                "data": [
                    {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
                ],
            }
        ).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        StandIn.bodies.append(body)
        rid = f"resp_{len(StandIn.bodies)}"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        item = {
            "type": "message",
            "id": "msg_1",
            "role": "assistant",
            "status": "in_progress",
            "content": [],
        }
        done = dict(
            item,
            status="completed",
            content=[{"type": "output_text", "text": "pong", "annotations": []}],
        )
        usage = {
            "input_tokens": 10,
            "output_tokens": 5,
            "total_tokens": 15,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        for chunk in (
            event("response.created", response={"id": rid}),
            event("response.output_item.added", output_index=0, item=item),
            event(
                "response.output_text.delta",
                item_id="msg_1",
                output_index=0,
                content_index=0,
                delta="pong",
            ),
            event("response.output_item.done", output_index=0, item=done),
            event(
                "response.completed", response={"id": rid, "status": "completed", "usage": usage}
            ),
        ):
            self.wfile.write(chunk)
        self.wfile.flush()


@pytest.fixture
def server():
    StandIn.bodies = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield httpd
    httpd.shutdown()


def test_a_run_goes_through_the_real_app_server_to_done(server, tmp_path, request):
    # Not under /tmp: the app-server refuses to create its helper binaries there.
    import pwd

    # The conftest points HOME at /tmp; the account's own cache directory is not under it.
    real_cache = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache"
    base = Path(tempfile.mkdtemp(prefix="run-one-", dir=real_cache))
    request.addfinalizer(lambda: shutil.rmtree(base, ignore_errors=True))
    home = base / "home"
    work = base / "work"
    home.mkdir()
    work.mkdir()
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@t.t"]
    subprocess.run([*git, "init", "-q", str(work)], check=True)
    (work / "a.txt").write_text("hi\n")
    subprocess.run([*git, "-C", str(work), "add", "."], check=True)
    subprocess.run([*git, "-C", str(work), "commit", "-qm", "init"], check=True)
    env = {
        "PATH": "/usr/bin:/bin:" + str(Path(RAGON).parent),
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{server.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(tmp_path / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        # The runner starts the app-server in a `systemd-run --user --scope` on Linux.
        "XDG_RUNTIME_DIR": f"/run/user/{os.getuid()}",
        "NO_COLOR": "1",
    }

    def ragon(*args, timeout=60):
        return subprocess.run(
            [RAGON, *args],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
            stdin=subprocess.DEVNULL,
        )

    added = ragon(
        "automations", "add", "--name", "pong", "--rrule", "FREQ=DAILY;BYHOUR=3;BYMINUTE=0",
        "--cwd", str(work), "--local", "--prompt", PROMPT, "--id", "pong1", "--json",
    )  # fmt: skip
    assert added.returncode == 0, added.stderr[-2000:]
    ran = ragon(
        "automations",
        "run-one",
        "run1",
        "--automation",
        "pong1",
        "--codex-home",
        str(home),
        timeout=170,
    )
    assert ran.returncode == 0, (ran.stdout + ran.stderr)[-2000:]
    record = json.loads((home / "ragon-automations/pong1/runs/run1.json").read_text())
    assert record["state"] == "done", record
    assert record["final_message"] == "pong"
    assert record["thread_id"], "thread/start returned a thread the turn ran on"
    # The turn's own request is the one carrying the prompt (a memory request may come too).
    turns = [json.dumps(b["input"]) for b in StandIn.bodies if PROMPT in json.dumps(b["input"])]
    assert turns, "no request carried the automation's prompt"
    sent = turns[0]
    # `turn/start`'s additionalContext reached the model as the automation's own info block.
    assert "<automation_info>automation_id: pong1" in sent
    assert "run_id: run1" in sent
