"""The shipped scheduler, `ragon automations serve`, fires scheduled tasks by itself.

`ragon automations serve` starts `ragon-automation-run-one`, which drives `ragon app-server`. Only the
model is a stand-in. Build first (`ragon-admin codex build`) or point RAGON_BIN at a built `ragon`.
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from contextlib import contextmanager, suppress
from http.server import ThreadingHTTPServer
from pathlib import Path

import pytest

from tests.built_ragon import scratch_folder
from tests.test_automation_run_one_real_app_server import StandIn, event
from tests.test_heartbeat_real_app_server import RAGON, RUNNER

PROMPT = "Check the repository and say pong."
CAUSE = "fixture-model-cannot-answer"

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the test reads /proc"),
]


class Model(StandIn):
    """Answers `pong`; `server.refuse` makes it return an error, `server.go_on` holds the answer."""

    def do_GET(self):  # noqa: N802
        if self.path == "/metrics":
            self.send_response(200)
            self.send_header("Content-Length", "33")
            self.end_headers()
            self.wfile.write(b"vllm:num_requests_running 0.0000\n")
        else:
            super().do_GET()

    def do_POST(self):  # noqa: N802
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        self.server.requests.append(body)
        if self.server.refuse:
            error = {"error": {"message": CAUSE, "type": "invalid_request_error"}}
            data = json.dumps(error).encode()
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        has_output = any(
            isinstance(entry, dict) and str(entry.get("type", "")).endswith("call_output")
            for entry in (body.get("input") or [])
        )
        names = {t.get("name") for t in (body.get("tools") or []) if isinstance(t, dict)}
        if self.server.command and not has_output and names & {"exec_command", "shell_command"}:
            if "exec_command" in names:
                tool_name, args = "exec_command", {"cmd": self.server.command}
            else:
                tool_name, args = "shell_command", {"command": self.server.command}
            item = {
                "type": "function_call",
                "id": "fc-1",
                "call_id": "call-1",
                "name": tool_name,
                "arguments": json.dumps(args),
            }
        else:
            self.server.asked.set()
            self.server.go_on.wait(120)
            item = {
                "type": "message",
                "id": "msg-1",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "pong", "annotations": []}],
            }
        usage = {
            "input_tokens": 10,
            "output_tokens": 5,
            "total_tokens": 15,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        with suppress(BrokenPipeError, ConnectionResetError):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(event("response.created", response={"id": "resp-1"}))
            self.wfile.write(event("response.output_item.done", output_index=0, item=item))
            done = {"id": "resp-1", "usage": usage}
            self.wfile.write(event("response.completed", response=done))


@contextmanager
def model_server(*, refuse: bool = False, held: bool = False, command: str | None = None):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.requests, server.refuse, server.command = [], refuse, command
    server.asked, server.go_on = threading.Event(), threading.Event()
    if not held:
        server.go_on.set()
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.go_on.set()
        server.shutdown()
        server.server_close()


def kill_running(folder: Path) -> bool:
    """Kills every process that runs a binary of `folder`; whether there was one."""
    found = False
    for entry in Path("/proc").glob("[0-9]*"):
        with suppress(OSError):
            if (entry / "exe").readlink().parent == folder:
                found = True
                os.kill(int(entry.name), signal.SIGKILL)
    return found


def kill_started(folder: Path) -> None:
    """Kills the processes that run a binary of this test's own folder and waits for them to exit."""
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline and kill_running(folder):
        time.sleep(0.05)


class Node:
    """A home with one task due every minute, and the scheduler to fire it."""

    def __init__(self, binary: Path, model: ThreadingHTTPServer) -> None:
        self.ragon, base = binary, binary.parent
        account_home = base / "home"
        self.home, self.work = base / "codex-home", base / "work"
        for folder in (account_home, self.home, self.work, base / "run"):
            folder.mkdir(parents=True, mode=0o700)
        (self.home / "config.toml").write_text(
            "[features]\nautomations_wave2 = true\n", encoding="utf-8"
        )
        self.env = {
            "PATH": os.defpath,
            "HOME": str(account_home),
            "CODEX_HOME": str(self.home),
            # The runner scopes the app-server with `systemd-run --user`, which needs the user bus.
            "XDG_RUNTIME_DIR": os.environ.get("XDG_RUNTIME_DIR", str(base / "run")),
            "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
            "DREAMFERENCE_CONFIG_PATH": str(base / "none.toml"),
            "DREAMFERENCE_RAGON_GMAIL": "false",
            "NO_COLOR": "1",
        }
        command = [binary, "automations", "add", "--name", "minute", "--id", "minute"]
        command += ["--rrule", "FREQ=MINUTELY", "--cwd", str(self.work), "--local"]
        command += ["--prompt", PROMPT, "--json"]
        added = subprocess.run(
            command, env=self.env, capture_output=True, text=True, timeout=60, check=False
        )
        assert added.returncode == 0, (added.stdout, added.stderr)
        self.log = base / "serve.log"
        self.serve: subprocess.Popen | None = None

    def start(self) -> None:
        with self.log.open("a") as log:
            self.serve = subprocess.Popen(
                [self.ragon, "automations", "serve"],
                cwd=self.work,
                env=self.env,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )

    def kill(self) -> None:
        """The node goes down: the scheduler and everything it started die at once."""
        if self.serve is None:
            return
        with suppress(ProcessLookupError):
            os.killpg(self.serve.pid, signal.SIGKILL)
        self.serve.wait(timeout=10)
        kill_started(self.ragon.parent)
        self.serve = None

    def records(self) -> dict[str, dict]:
        found = {}
        for path in (self.home / "ragon-automations" / "minute" / "runs").glob("*.json"):
            with suppress(ValueError, OSError):
                found[path.stem] = json.loads(path.read_text(encoding="utf-8"))
        return found

    def wait_for(self, wanted, seconds: float = 150) -> tuple[str, dict]:
        """The first run record for which `wanted(record)` is true."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            assert self.serve is not None and self.serve.poll() is None, self.output()
            for run, record in self.records().items():
                if wanted(record):
                    return run, record
            time.sleep(0.2)
        pytest.fail(f"no such run: {self.records()}\n{self.output()}")

    def output(self) -> str:
        return self.log.read_text(encoding="utf-8", errors="replace")[-3000:]


@pytest.fixture
def ragon(request) -> Path:
    """The built `ragon`, its runner and its scheduler in a folder of their own, as installed."""
    names = (RAGON.name, RUNNER, "ragon-automations")
    missing = [name for name in names if not RAGON.with_name(name).is_file()]
    if missing:
        message = f"no built {missing} beside {RAGON}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(message)
        pytest.skip(message)
    # Not under /tmp or the real home (#3861): the app-server refuses /tmp for helper binaries.
    base = scratch_folder("scheduler-")
    request.addfinalizer(lambda: shutil.rmtree(base, ignore_errors=True))
    for name in names:
        shutil.copy2(RAGON.with_name(name), base / name)
    return base / RAGON.name


def ended(record: dict) -> bool:
    return bool(record.get("ended_at_ms"))


def test_a_due_task_is_run_by_the_scheduler_with_no_client_open(ragon):
    with model_server() as model:
        node = Node(ragon, model)
        node.start()
        try:
            _, record = node.wait_for(ended)
        finally:
            node.kill()

    assert record["state"] == "done", (record.get("error"), node.output())
    assert record["final_message"] == "pong"
    assert any(PROMPT in json.dumps(request.get("input")) for request in model.requests)


def test_a_scheduled_run_the_model_refuses_fails_and_names_the_reason(ragon):
    with model_server(refuse=True) as model:
        node = Node(ragon, model)
        node.start()
        try:
            _, record = node.wait_for(ended)
        finally:
            node.kill()

    assert model.requests, (record.get("error"), node.output())
    assert record["state"] == "failed", (record.get("error"), node.output())
    assert CAUSE in record["error"], record
    assert not record.get("final_message"), record


def test_a_run_cut_off_by_a_restart_is_failed_as_interrupted_and_not_run_again(ragon):
    with model_server(held=True) as model:
        node = Node(ragon, model)
        node.start()
        try:
            assert model.asked.wait(150), node.output()
            run_id, before = node.wait_for(lambda r: r.get("state") == "running", 30)
            node.kill()
            node.start()
            _, record = node.wait_for(lambda r: r.get("run_id") == run_id and ended(r), 60)
            model.go_on.set()
            _, later = node.wait_for(
                lambda r: r["scheduled_at_ms"] > before["scheduled_at_ms"] and ended(r), 90
            )
            same_time = [
                r
                for r in node.records().values()
                if r["scheduled_at_ms"] == before["scheduled_at_ms"]
            ]
        finally:
            node.kill()

    assert (record["state"], record["error"]) == ("failed", "interrupted"), (
        record.get("error"),
        node.output(),
    )
    assert record["scheduled_at_ms"] == before["scheduled_at_ms"]
    assert len(same_time) == 1, same_time
    assert (later["state"], later.get("final_message")) == ("done", "pong"), later
