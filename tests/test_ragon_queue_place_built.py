"""The built `ragon` shows its place in the primary's queue while its request waits (FRONTDOOR R28).

`ragon-rs/queue` tests what is told and when; what nothing else covers is that Codex's core asks
(codex-patches 0059) and that the place reaches the clients. Here a stand-in primary on a free
loopback port holds the model request and says 2, then 1, then that the request has its seat.
"""

import json
import os
import re
import select
import shutil
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from conftest import profile_home

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
MODEL = "stand-in/queue-model"
GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
DRAWN = re.compile(
    r"\x1b\[(?P<row>\d+);(?P<column>\d+)H|(?P<erase>\x1b\[0?K)|\x1b\[[0-?]*[ -/]*[@-~]"
    r"|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-Za-z]|\x1b[=>78M]|(?P<letter>[^\x00-\x1f])"
)

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(os.name != "posix", reason="the terminal is a pty"),
]


@pytest.fixture(autouse=True)
def _need_built_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        message = f"no built ragon at {RAGON}"
        if GATE:
            pytest.fail(message)
        pytest.skip(message)


class Primary(ThreadingHTTPServer):
    """Holds each model request until its own thread has asked for its place three times."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.asked: list[str] = []  # the thread each question named
        self.traceparents: list[list[str]] = []  # those of each model request
        self.seats = threading.Condition()
        self.closed = False

    def place(self, thread):
        """2, then 1, then None: it has its seat."""
        with self.seats:
            self.asked.append(thread)
            self.seats.notify_all()
            return {1: 2, 2: 1}.get(self.asked.count(thread))

    def hold(self, thread):
        with self.seats:
            self.seats.wait_for(lambda: self.closed or self.asked.count(thread) >= 3, 60)


class Handler(BaseHTTPRequestHandler):
    server: Primary

    def log_message(self, *args):
        pass

    def reply(self, status, body):
        body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/ragon/v1/queue":
            self.reply(200, {"position": self.server.place(self.headers.get("thread-id"))})
        elif self.path.startswith("/v1/models"):
            served = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
            self.reply(200, {"object": "list", "data": [served]})
        else:
            self.reply(404, {})

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.server.traceparents.append(self.headers.get_all("traceparent", []))
        self.server.hold(self.headers.get("thread-id"))
        text = [{"type": "output_text", "text": "the answer", "annotations": []}]
        item = {"type": "message", "id": "msg_1", "role": "assistant", "content": text}
        usage = {"input_tokens": 9, "output_tokens": 5, "total_tokens": 14}
        done = {"id": "resp_1", "status": "completed", "usage": usage}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in (
            {"type": "response.created", "response": {"id": "resp_1"}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": done},
        ):
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())


@pytest.fixture
def primary():
    server = Primary()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield server
    with server.seats:
        server.closed = True
        server.seats.notify_all()
    server.shutdown()
    server.server_close()


@pytest.fixture
def ragon(primary, request):
    """Starts `ragon` against the stand-in, in a home outside /tmp, where it makes its helpers."""
    cache = profile_home() / ".cache"
    cache.mkdir(exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="queue-place-", dir=cache)).resolve()  # the path it trusts
    request.addfinalizer(lambda: shutil.rmtree(base, ignore_errors=True))
    home, work = base / "home", base / "work"
    home.mkdir()
    work.mkdir()
    trusted = f'[projects."{work}"]\ntrust_level = "trusted"\n'
    (home / "config.toml").write_text(trusted)
    (base / "ragon.toml").write_text("")
    env = {
        "PATH": "/usr/bin:/bin:" + str(Path(RAGON).parent),
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{primary.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(base / "ragon.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "TERM": "xterm-256color",
    }

    def start(*args, **pipes):
        process = subprocess.Popen([RAGON, *args], cwd=work, env=env, **pipes)

        def end():
            process.kill()
            process.wait(10)

        request.addfinalizer(end)
        return process

    start.home = home
    return start


@pytest.mark.parametrize("on", [True, False])
def test_a_model_request_names_the_trace_of_its_turn_only_while_telemetry_is_on(ragon, primary, on):
    """Codex's core names it (codex-patches 0083), so that the gate and the engine join the trace (#162)."""
    config = ragon.home / "config.toml"
    config.write_text(config.read_text() + f"[features]\ntelemetry = {str(on).lower()}\n")
    run = ragon("exec", "--skip-git-repo-check", "hi", stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
    with primary.seats:
        primary.closed = True  # this test waits for no place in the queue
        primary.seats.notify_all()
    output, _ = run.communicate(timeout=100)
    assert b"the answer" in output
    assert primary.traceparents
    for sent in primary.traceparents:
        assert len(sent) == int(on), sent
        assert all(re.fullmatch(r"00-[0-9a-f]{32}-[0-9a-f]{16}-01", each) for each in sent), sent


def test_the_app_server_tells_its_clients_the_place(ragon, primary):
    server = ragon("app-server", stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    threading.Timer(100, server.kill).start()

    def send(message):
        server.stdin.write(json.dumps(message) + "\n")
        server.stdin.flush()

    def until(found):
        for line in server.stdout:
            message = json.loads(line)
            seen.append(message)
            if found(message):
                return message
        raise AssertionError(f"the app-server ended: {seen[-5:]}")

    seen = []
    client = {"name": "test", "title": None, "version": "1"}
    send({"id": 1, "method": "initialize", "params": {"clientInfo": client}})
    until(lambda m: m.get("id") == 1)
    send({"method": "initialized"})
    send({"id": 2, "method": "thread/start", "params": {}})
    thread = until(lambda m: m.get("id") == 2)["result"]["thread"]["id"]
    text = [{"type": "text", "text": "hi", "text_elements": []}]
    send({"id": 3, "method": "turn/start", "params": {"threadId": thread, "input": text}})
    turn = until(lambda m: m.get("method") == "turn/completed")["params"]["turn"]
    assert (turn["status"], turn["error"]) == ("completed", None)

    told = [m["params"] for m in seen if m.get("method") == "error"]
    assert [
        (each["error"]["message"], each["error"]["codexErrorInfo"], each["willRetry"])
        for each in told
    ] == [
        ("You are number 2 in the queue", "serverOverloaded", True),
        ("You are number 1 in the queue", "serverOverloaded", True),
        ("Working", None, True),
    ]
    assert {(each["threadId"], each["turnId"]) for each in told} == {(thread, turn["id"])}
    assert thread in primary.asked, "it names its own request"


def lines_shown(output):
    """Every line the terminal showed: it redraws only the letters that differ from the last frame."""
    cells, shown, row, column = {}, set(), 1, 1
    for drawn in DRAWN.finditer(output):
        if drawn["row"]:
            row, column = int(drawn["row"]), int(drawn["column"])
        elif drawn["erase"]:
            cells = {at: cell for at, cell in cells.items() if at[0] != row or at[1] < column}
        elif drawn["letter"]:
            cells[row, column] = drawn["letter"]
            column += 1
        elif drawn[0] == "\x1b[?2026l":  # the end of a frame
            width = max((at[1] for at in cells), default=0) + 1
            for line in {at[0] for at in cells}:
                shown.add("".join(cells.get((line, at), " ") for at in range(1, width)).strip())
    return shown


def test_the_terminal_shows_the_place(ragon, primary):
    import pty

    ours, theirs = pty.openpty()
    pipes = {"stdin": theirs, "stdout": theirs, "stderr": theirs, "start_new_session": True}
    import fcntl
    import struct
    import termios

    fcntl.ioctl(theirs, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    ragon("hi", **pipes)
    os.close(theirs)

    output, until = b"", time.monotonic() + 100
    while b"answer" not in output:
        assert time.monotonic() < until, output[-3000:]
        if not select.select([ours], [], [], 1)[0]:
            continue
        piece = os.read(ours, 65536)
        if b"\x1b[6n" in piece:  # it asks where the cursor is
            os.write(ours, b"\x1b[1;1R")
        output += piece
    os.close(ours)
    shown = lines_shown(output.decode(errors="replace"))
    for place in ("You are number 2 in the queue", "You are number 1 in the queue"):
        assert any(place in line for line in shown), sorted(shown)
