"""A session of the built `ragon` asks the upstream vendor for nothing and sends no usage analytics.

Tracker #3675 (codex-patches 0015: no startup sync of the vendor's plugin catalogue) and #3661
(0013: no analytics, whatever the sign-in says). A stand-in primary answers one turn and records
every request; every other connection has to go through a proxy that records whom it was for and
serves nothing. Signed out is the home in which Codex fetches the catalogue, signed in with an
account the one in which it reports usage to `chatgpt_base_url`, which the launcher points at the
primary.
"""

import json
import os
import queue
import ssl
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path

import pytest
from remote_conform import environment
from test_remote_conform_t11 import PRIMARY, StandInServer, VendorProxy, sign_in

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
#: How long the program is left alone after its turn: its catalogue sync starts at once, its
#: analytics queue sends within a second.
SETTLE_S = 5.0

pytestmark = [pytest.mark.installed_binary, built_here(RAGON)]


@pytest.fixture(autouse=True)
def _need_built_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        (pytest.fail if GATE else pytest.skip)(f"needs the built ragon at {RAGON}")


class Primary(StandInServer):
    """One model that answers every turn with `hi`; records the path of every request."""

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.paths: list[str] = []
        self.turns_signed: list[bool] = []
        self.ca: Path | None = None
        self.url = f"http://127.0.0.1:{self.server_address[1]}"
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def prove(self, folder: Path) -> None:
        """Proves itself over TLS from here on, as `ragon` asks of the primary it is signed in to."""
        files = Path(ModelGateTls.ensure(folder, ["localhost"]))
        self.ca = files / CA_CERT
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(files / SERVER_CERT, files / SERVER_KEY)
        self.url = f"https://localhost:{self.server_address[1]}"


class Handler(BaseHTTPRequestHandler):
    server: Primary

    def log_message(self, *args):
        pass

    def answer(self, code: int, kind: str, payload: bytes):
        self.send_response(code)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.server.paths.append(self.path)
        if self.path.startswith("/v1/models"):
            model = {"id": "stand-in", "object": "model", "max_model_len": 32768}
            listing = {"object": "list", "data": [model]}
            self.answer(200, "application/json", json.dumps(listing).encode())
        elif self.server.ca and self.path == "/ragon/v1/info":
            who = dict.fromkeys(("node_id", "node_name", "primary_id", "primary_name"), PRIMARY)
            info = {**who, "accounts": True, "follows": None}
            self.answer(200, "application/json", json.dumps(info).encode())
        elif self.server.ca and self.path == "/ragon/v1/ca.pem":
            self.answer(200, "application/x-pem-file", self.server.ca.read_bytes())
        else:
            self.answer(404, "application/json", b"{}")

    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length") or 0))
        self.server.paths.append(self.path)
        if self.path != "/v1/responses":
            self.answer(404, "application/json", b"{}")
            return
        self.server.turns_signed.append("authorization" in self.headers)
        said = {"type": "output_text", "text": "hi"}
        item = {"type": "message", "role": "assistant", "id": "m1", "content": [said]}
        events = [
            {"type": "response.created", "response": {"id": "r1"}},
            {"type": "response.output_item.done", "item": item},
            {"type": "response.completed", "response": {"id": "r1", "output": []}},
        ]
        stream = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events)
        self.answer(200, "text/event-stream", stream.encode())


def exec_turn(env: dict, work: Path) -> None:
    done = subprocess.run(
        [str(RAGON), "exec", "--skip-git-repo-check", "hello"],
        env=env,
        cwd=work,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert done.returncode == 0, done.stderr[-2000:]
    time.sleep(1.0)


def app_server_turn(env: dict, work: Path) -> None:
    """One chat of the app-server, as the desktop app has it, then `SETTLE_S` with the server up."""
    with (work / "app-server.log").open("wb") as log:
        proc = subprocess.Popen(
            [str(RAGON), "app-server"],
            env=env,
            cwd=work,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=log,
            text=True,
        )
    said: queue.Queue = queue.Queue()

    def read():
        for line in proc.stdout:
            said.put(json.loads(line))

    threading.Thread(target=read, daemon=True).start()

    def send(**frame):
        proc.stdin.write(json.dumps(frame) + "\n")
        proc.stdin.flush()

    def wait(what, limit_s=60.0) -> dict:
        until = time.monotonic() + limit_s
        while True:
            try:
                frame = said.get(timeout=max(0.0, until - time.monotonic()))
            except queue.Empty:
                pytest.fail((work / "app-server.log").read_text(errors="replace")[-2000:])
            if what(frame):
                assert "error" not in frame, frame
                return frame

    try:
        client = {"name": "egress", "version": "1"}
        send(id=1, method="initialize", params={"clientInfo": client, "capabilities": {}})
        wait(lambda f: f.get("id") == 1)
        send(method="initialized")
        send(id=2, method="thread/start", params={"cwd": str(work)})
        thread = wait(lambda f: f.get("id") == 2)["result"]["thread"]["id"]
        words = [{"type": "text", "text": "hello"}]
        send(id=3, method="turn/start", params={"threadId": thread, "input": words})
        wait(lambda f: f.get("id") == 3)
        wait(lambda f: f.get("method") == "turn/completed")
        time.sleep(SETTLE_S)
    finally:
        proc.kill()
        proc.wait()


@pytest.fixture
def recorders():
    primary, proxy = Primary(), VendorProxy()
    yield primary, proxy
    primary.shutdown()
    primary.server_close()
    proxy.close()


def start_env(home: Path, primary: Primary, proxy: VendorProxy) -> dict:
    through = f"http://127.0.0.1:{proxy.port}"
    env = environment(home)
    env.update(HTTPS_PROXY=through, HTTP_PROXY=through, NO_PROXY="127.0.0.1,localhost")
    env["DREAMFERENCE_VLLM_HOST"] = primary.url
    return env


@pytest.mark.parametrize("turn", [exec_turn, app_server_turn])
@pytest.mark.parametrize("signed_in", [False, True], ids=["signed-out", "signed-in"])
def test_a_session_reaches_no_vendor_and_reports_no_usage(tmp_path, recorders, signed_in, turn):
    primary, proxy = recorders
    home, work = tmp_path / "home", tmp_path / "work"
    work.mkdir()
    if signed_in:
        primary.prove(tmp_path / "tls")
    env = start_env(home, primary, proxy)
    if signed_in:
        sign_in(home, primary)
    turn(env, work)
    assert "/v1/responses" in primary.paths, primary.paths
    assert set(primary.turns_signed) == {signed_in}  # the account's turn, or nobody's
    assert [path for path in primary.paths if "analytics" in path] == []
    assert proxy.lines == []


def test_the_proxy_records_a_connection_to_the_vendor(tmp_path, recorders):
    """What the cases above find empty does fill: a program of the same environment asks for GitHub."""
    primary, proxy = recorders
    ask = "import urllib.request; urllib.request.urlopen('https://github.com/', timeout=10)"
    env = start_env(tmp_path / "home", primary, proxy)
    done = subprocess.run([sys.executable, "-c", ask], env=env, capture_output=True, timeout=60)
    assert done.returncode != 0
    assert [line.split()[:2] for line in proxy.lines] == [["CONNECT", "github.com:443"]]
