"""First answer through the installed admin entry point and the built Ragon."""

import json
import os
import subprocess
import sys
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import NamedTuple
from urllib.parse import urlsplit

import pytest

from dreamference.config import DEFAULT_MODEL

ANSWER = "synthetic first answer"
PROMPT = "Reply with the single word: ready"
FIXTURE = Path(__file__).parent / "fixtures" / "first_run"
pytestmark = pytest.mark.installed_binary


class ModelServer(ThreadingHTTPServer):
    """Loopback endpoint that listens only once the launch step has started the server.

    `server start` refuses a port another program listens on; until then this one is only kept.
    """

    def __init__(self, home: Path, answer: str):
        super().__init__(("localhost", 0), ModelHandler, bind_and_activate=False)
        self.server_bind()
        self.home = home
        self.answer = answer
        self.requests: list[dict] = []
        self.over = threading.Event()
        self.listening = False

    def serve_once_started(self) -> None:
        while not (self.home / "serving").is_file():
            if self.over.wait(0.02):
                return
        self.listening = True
        self.server_activate()
        self.serve_forever()


class ModelHandler(BaseHTTPRequestHandler):
    server: ModelServer

    def reply(self, body: bytes, content_type: str = "application/json") -> None:
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        if self.path != "/v1/models":
            self.send_error(404)
            return
        serving = self.server.home / "serving"
        if not serving.is_file():
            self.send_error(503)
            return
        data = {"data": [{"id": serving.read_text(encoding="utf-8"), "max_model_len": 32768}]}
        self.reply(json.dumps(data).encode())

    def do_POST(self) -> None:
        if not (self.server.home / "serving").is_file():
            self.send_error(503)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        path = urlsplit(self.path).path
        if path in {"/v1/chat/completions", "/v1/completions"}:
            self.reply(b'{"choices":[{"text":"ok","message":{"content":"ok"}}]}')
            return
        if path != "/v1/responses":
            self.send_error(404)
            return
        self.server.requests.append(body)
        events = [
            {"type": "response.created", "response": {"id": "resp_first_run"}},
            {
                "type": "response.output_item.done",
                "item": {
                    "type": "message",
                    "id": "msg_first_run",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": self.server.answer}],
                },
            },
            {"type": "response.completed", "response": {"id": "resp_first_run"}},
        ]
        data = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events)
        self.reply(data.encode(), "text/event-stream")


class FirstRunFixture(NamedTuple):
    home: Path
    bin_dir: Path
    server: ModelServer
    scenario: str


@pytest.fixture
def candidate() -> Path:
    raw = os.environ.get("RAGON_FIRST_RUN_BIN")
    if raw is None:
        pytest.skip("set RAGON_FIRST_RUN_BIN to the built Ragon to run the first-answer gate")
    binary = Path(raw).resolve()
    assert binary.is_file() and os.access(binary, os.X_OK), binary
    return binary


@pytest.fixture
def first_run_fixture(tmp_path: Path, candidate: Path, request) -> Iterator[FirstRunFixture]:
    scenario = request.param
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    docker = bin_dir / "docker"
    docker.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    docker.chmod(0o755)
    installed = tmp_path / ".local/share/dreamference/ragon/bin"
    installed.mkdir(parents=True)
    (installed / "ragon").symlink_to(candidate)
    # FirstRun.admin starts a fresh Python for every command. Install the same stand-ins
    # at each child startup and fail closed if the fixture cannot be loaded.
    (bin_dir / "sitecustomize.py").write_text(
        "import os\n"
        "try:\n"
        "    from hardware import install\n"
        "    install()\n"
        "except BaseException:\n"
        "    import traceback\n"
        "    traceback.print_exc()\n"
        "    os._exit(95)\n",
        encoding="utf-8",
    )
    with ModelServer(tmp_path, "" if scenario == "empty-answer" else ANSWER) as server:
        thread = threading.Thread(target=server.serve_once_started)
        thread.start()
        try:
            yield FirstRunFixture(tmp_path, bin_dir, server, scenario)
        finally:
            server.over.set()
            if server.listening:
                server.shutdown()
            thread.join()


def run_init(fixture: FirstRunFixture) -> tuple[subprocess.CompletedProcess[str], str, list[dict]]:
    home, bin_dir, server, scenario = fixture
    port = str(server.server_port)
    # Allowlist the entire child environment so auth, proxies and node discovery settings
    # from the machine cannot be inherited by the admin children or the launcher.
    env = {
        "HOME": str(home),
        "PATH": os.pathsep.join((str(bin_dir), os.defpath)),
        "PYTHONPATH": os.pathsep.join((str(bin_dir), str(FIXTURE))),
        "TMPDIR": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://localhost:{port}",
        "FIRST_RUN_FIXTURE_PORT": port,
        "FIRST_RUN_FIXTURE_SCENARIO": scenario,
        "HF_HUB_OFFLINE": "1",
    }
    done = subprocess.run(
        [str(Path(sys.executable).with_name("ragon-admin")), "init", "--model", DEFAULT_MODEL],
        cwd=home,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        timeout=90,
        check=False,
    )
    log_path = home / ".local/state/dreamference/first-run.log"
    log = log_path.read_text(encoding="utf-8") if log_path.is_file() else ""
    requests = [body for body in server.requests if PROMPT in json.dumps(body.get("input"))]
    return done, log, requests


@pytest.mark.parametrize("first_run_fixture", ["success"], indirect=True)
def test_init_answers_on_a_fresh_home(first_run_fixture):
    done, log, requests = run_init(first_run_fixture)
    assert done.returncode == 0, f"{done.stdout}\n{log}"
    assert f"ragon answered: {ANSWER}" in done.stdout, f"{done.stdout}\n{log}"
    assert "This node is ready" in done.stdout
    assert len(requests) == 1
    assert requests[0]["model"] == DEFAULT_MODEL


@pytest.mark.parametrize(
    ("first_run_fixture", "failure", "downloaded", "serving", "smoke_requests"),
    [
        ("host-check", "host settings missing", False, False, 0),
        ("download", "the download failed", False, False, 0),
        ("server-start", "the model server did not start", True, False, 0),
        ("empty-answer", "ragon gave no answer", True, True, 1),
    ],
    indirect=["first_run_fixture"],
)
def test_init_exits_nonzero_on_a_failed_step(
    first_run_fixture, failure, downloaded, serving, smoke_requests
):
    done, log, requests = run_init(first_run_fixture)
    assert done.returncode == 1, f"{done.stdout}\n{log}"
    assert failure in done.stdout, f"{done.stdout}\n{log}"
    assert "This node is ready" not in done.stdout
    assert (first_run_fixture.home / "downloaded").is_file() == downloaded
    assert (first_run_fixture.home / "serving").is_file() == serving
    assert len(requests) == smoke_requests
