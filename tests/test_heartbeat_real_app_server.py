"""A due heartbeat answers in its own chat with no client open (tracker #793).

Everything between the schedule and the chat is the built product: `ragon web serve` starts the
scheduler, which starts the shared `ragon app-server`, which `ragon-automation-run-one` drives.
Only the model is a stand-in. It asks for a command outside the sandbox before it answers, so the
run ends only when nobody has to approve anything, and the chat's own approval policy is read back
afterwards.

Run with `RAGON_BIN` naming a built `ragon` that has `ragon-automation-run-one` beside it;
`RAGON_RELEASE_GATE=1` turns a missing binary into a failure.
"""

import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import suppress
from http.server import ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue

import pytest

from tests.test_automation_run_one_real_app_server import StandIn, event

# Only a named build: the installed `ragon` may be older than this checkout.
RAGON = Path(os.environ.get("RAGON_BIN") or "RAGON_BIN-is-not-set")
RUNNER = "ragon-automation-run-one"
ASK = "Remember the word heron."
PROMPT = "Look at the build once more."
RESULT = "The build is still green."

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the scheduler's web server runs on Linux"),
]


class Model(StandIn):
    """Asks once to leave the sandbox in a scheduled turn, then reports."""

    def do_GET(self):  # noqa: N802
        if self.path.startswith("/health"):
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            super().do_GET()

    def do_POST(self):  # noqa: N802
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        self.server.requests.append(body)
        items = body.get("input", [])
        scheduled = PROMPT in json.dumps(items)
        asked = any(item.get("call_id") == "call-out" for item in items)
        if scheduled and not asked:
            names = {tool.get("name") for tool in body.get("tools", [])}
            tool, key = (
                ("exec_command", "cmd") if "exec_command" in names else ("shell_command", "command")
            )
            arguments = {
                key: f"touch {self.server.outside}",
                "sandbox_permissions": "require_escalated",
                "justification": "write outside the project",
            }
            item = {
                "type": "function_call",
                "id": "fc-out",
                "call_id": "call-out",
                "name": tool,
                "arguments": json.dumps(arguments),
            }
        else:
            text = RESULT if scheduled else "I will."
            item = {
                "type": "message",
                "id": "msg-1",
                "role": "assistant",
                "content": [{"type": "output_text", "text": text, "annotations": []}],
            }
        usage = {
            "input_tokens": 10,
            "output_tokens": 5,
            "total_tokens": 15,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        response = {"id": f"resp-{len(self.server.requests)}"}
        self.wfile.write(event("response.created", response=response))
        self.wfile.write(event("response.output_item.done", output_index=0, item=item))
        self.wfile.write(event("response.completed", response={**response, "usage": usage}))


class AppServer:
    """A private `ragon app-server`: how the chat is made before, and read after, the heartbeat."""

    def __init__(self, ragon: Path, work: Path, env: dict[str, str]) -> None:
        self.proc = subprocess.Popen(
            [ragon, "app-server"],
            cwd=work,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        self.lines: Queue[dict] = Queue()
        self.next_id = 0
        threading.Thread(target=self._read, daemon=True).start()

    def __enter__(self) -> "AppServer":
        client = {"name": "test", "title": None, "version": "0"}
        self.request(
            "initialize", {"clientInfo": client, "capabilities": {"experimentalApi": True}}
        )
        self._send({"method": "initialized"})
        return self

    def __exit__(self, *_exc: object) -> None:
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)

    def _read(self) -> None:
        for line in self.proc.stdout:
            with suppress(ValueError):
                self.lines.put(json.loads(line))

    def _send(self, message: dict) -> None:
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def until(self, what: str, wanted) -> dict:
        deadline = time.monotonic() + 60
        while (left := deadline - time.monotonic()) > 0:
            with suppress(Empty):
                message = self.lines.get(timeout=left)
                if wanted(message):
                    return message
        pytest.fail(f"the app-server never sent {what}")

    def request(self, method: str, params: dict) -> dict:
        self.next_id += 1
        wanted = self.next_id
        self._send({"id": wanted, "method": method, "params": params})
        answer = self.until(
            f"an answer to {method}", lambda m: m.get("id") == wanted and "method" not in m
        )
        assert "error" not in answer, answer
        return answer["result"]


@pytest.fixture
def ragon(request) -> Path:
    """The built `ragon` and its runner in a folder of their own, as an install lays them out."""
    built = {name: RAGON.with_name(name) for name in (RAGON.name, RUNNER)}
    missing = [str(path) for path in built.values() if not path.is_file()]
    if missing:
        message = f"no built binaries at {missing}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(message)
        pytest.skip(message)
    import pwd  # POSIX only, so not at the top: the file is collected on Windows too.

    # Not under /tmp: the app-server refuses to create its helper binaries there.
    cache = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache"
    base = Path(tempfile.mkdtemp(prefix="heartbeat-", dir=cache))
    request.addfinalizer(lambda: shutil.rmtree(base, ignore_errors=True))
    shutil.copy2(built[RAGON.name], base / "ragon")
    shutil.copy2(built[RUNNER], base / RUNNER)
    return base / "ragon"


def heartbeat(home: Path, thread: str) -> Path:
    """An hourly heartbeat for the chat that came due five seconds ago; returns its runs folder."""
    due = int(time.time()) * 1000 - 5000
    folder = home / "automations" / "beat"
    folder.mkdir(parents=True)
    fields = {
        "version": 1,
        "id": "beat",
        "kind": "heartbeat",
        "name": "Build watcher",
        "prompt": PROMPT,
        "status": "ACTIVE",
        "rrule": "FREQ=HOURLY",
        "target_thread_id": thread,
        "created_at": due - 3_600_000,
        "updated_at": due - 3_600_000,
    }
    text = "".join(f"{key} = {json.dumps(value)}\n" for key, value in fields.items())
    (folder / "automation.toml").write_text(text, encoding="utf-8")
    sidecars = home / "ragon-automations"
    sidecars.mkdir(exist_ok=True)
    state = {"last_tick_ms": due - 1000, "next_due_ms": {}}
    (sidecars / "scheduler.json").write_text(json.dumps(state), encoding="utf-8")
    return sidecars / "beat" / "runs"


def finished_run(runs: Path, web: subprocess.Popen) -> dict:
    deadline = time.monotonic() + 90
    record: dict = {}
    while time.monotonic() < deadline:
        assert web.poll() is None, "ragon web exited"
        for path in runs.glob("*.json"):
            with suppress(ValueError):
                record = json.loads(path.read_text(encoding="utf-8"))
        if record.get("ended_at_ms"):
            return record
        time.sleep(0.1)
    pytest.fail(f"the heartbeat did not finish: {record}")


def policies(home: Path, thread: str) -> list[str]:
    """The approval policies in the chat's file, of its turns and of its settings, in order."""
    (path,) = (home / "sessions").rglob(f"rollout-*{thread}.jsonl")
    found = []
    for line in path.read_text(encoding="utf-8").splitlines(keepends=True):
        if not line.endswith("\n"):
            break  # still being written
        item = json.loads(line)
        settings = item["payload"].get("thread_settings", item["payload"])
        if (
            item["type"] == "turn_context"
            or item["payload"].get("type") == "thread_settings_applied"
        ):
            found.append(settings["approval_policy"])
    return found


def test_a_due_heartbeat_answers_in_its_chat_with_no_client_open(ragon):
    base = ragon.parent
    home, work = base / "home" / ".ragon", base / "work"
    for folder in (home, work, base / "run"):
        folder.mkdir(parents=True, mode=0o700)
    (home / "config.toml").write_text("[features]\nchat_heartbeats = true\n", encoding="utf-8")
    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    model.requests, model.outside = [], base / "outside"
    threading.Thread(target=model.serve_forever, daemon=True).start()
    env = {
        "PATH": os.defpath,
        "HOME": str(home.parent),
        "CODEX_HOME": str(home),
        "XDG_RUNTIME_DIR": str(base / "run"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(base / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    try:
        with AppServer(ragon, work, env) as chat:
            settings = {
                "cwd": str(work),
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
            }
            thread = chat.request("thread/start", settings)["thread"]["id"]
            text = {"type": "text", "text": ASK, "text_elements": []}
            chat.request("turn/start", {"threadId": thread, "input": [text]})
            chat.until("the end of the first turn", lambda m: m.get("method") == "turn/completed")

        runs = heartbeat(home, thread)
        with (base / "web.log").open("w") as log:
            web = subprocess.Popen(
                [ragon, "web", "serve", "--port", "0"],
                cwd=work,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
        try:
            record = finished_run(runs, web)
            # The runner asks for the chat's policy last; the app-server writes it a moment later.
            deadline = time.monotonic() + 15
            while policies(home, thread)[-1] == "never" and time.monotonic() < deadline:
                time.sleep(0.1)
        finally:
            web.terminate()
            with suppress(subprocess.TimeoutExpired):
                web.wait(timeout=10)
            with suppress(ProcessLookupError):
                os.killpg(web.pid, signal.SIGKILL)
            web.wait(timeout=5)
            print((base / "web.log").read_text(encoding="utf-8")[-2000:])

        assert record["state"] == "done", record
        assert record["thread_id"] == thread
        assert record["final_message"] == RESULT
        assert record["approval_policy"] == "never"
        assert not model.outside.exists(), "the command ran outside the sandbox unasked"
        # The model was given the chat so far, not a new one.
        scheduled = [json.dumps(r["input"]) for r in model.requests if PROMPT in json.dumps(r)]
        assert scheduled and all(ASK in sent for sent in scheduled)

        # The heartbeat ran at `never`; the chat goes on with the last policy written to its file.
        written = policies(home, thread)
        assert "never" in written and written[-1] == "on-request", written

        # Opened again, the chat shows the result and asks for approval as before.
        with AppServer(ragon, work, env) as chat:
            chat_now = chat.request("thread/resume", {"threadId": thread})
            assert chat_now["approvalPolicy"] == "on-request"
            assert RESULT in json.dumps(chat_now["thread"]["turns"])
    finally:
        model.shutdown()
        model.server_close()
