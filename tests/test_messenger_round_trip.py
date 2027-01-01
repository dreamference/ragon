"""Matrix through the release bridge, web relay and app-server to a mock model.

Run with RAGON_MESSENGER_BIN pointing to a built release executable. The release build does so with
`RAGON_RELEASE_GATE=1`, which turns a missing executable into a failure instead of a skip.
"""

import json
import os
import shutil
import signal
import subprocess
import sys
import time
from contextlib import ExitStack, contextmanager, suppress
from http.server import ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue
from tempfile import TemporaryDirectory
from threading import Event, Thread
from urllib.parse import unquote, urlsplit

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from mock_engine import MODEL, MockEngineHandler

pytestmark = pytest.mark.installed_binary

BOT = "@bot:example.test"
PHONE = "@phone:example.test"
ROOM = "!direct:example.test"
# Who can read the direct room: the bridge asks before it reads or sends anything private.
ROOM_STATE = [
    {"type": kind, "state_key": key, "sender": BOT, "content": content}
    for kind, key, content in (
        ("m.room.member", BOT, {"membership": "join"}),
        ("m.room.member", PHONE, {"membership": "join"}),
        ("m.room.join_rules", "", {"join_rule": "invite"}),
        ("m.room.history_visibility", "", {"history_visibility": "invited"}),
    )
]
PHONE_TEXT = "A phone message for the messenger regression test."
FINAL_INSTRUCTION = "the last answer was stopped because"
ANSWER = "Reply from the mock model."
PARTIAL = "The model started its long answer."
FINAL = "The model finished a short follow-up."


class MessengerEndpoint(MockEngineHandler):
    """Serve the mock model and the narrow Matrix HTTP surface used by the bridge."""

    def do_GET(self):  # noqa: N802
        path = urlsplit(self.path).path
        if path == "/ragon/v1/info":
            self.reply(200, {"accounts": False})
        elif path == "/_matrix/client/v3/account/whoami":
            self.reply(200, {"user_id": BOT})
        elif unquote(path) == f"/_matrix/client/v3/rooms/{ROOM}/state":
            self.reply(200, ROOM_STATE)
        elif path == "/_matrix/client/v3/sync":
            try:
                number, text = self.server.inbox.get(timeout=0.25)
            except Empty:
                with suppress(BrokenPipeError, ConnectionResetError):
                    self.reply(200, {"next_batch": "idle"})
                return
            event = {
                "type": "m.room.message",
                "event_id": f"$phone-{number}",
                "sender": PHONE,
                "content": {"msgtype": "m.text", "body": text},
            }
            room = {
                "summary": {"m.joined_member_count": 2},
                "timeline": {"events": [event]},
            }
            self.reply(200, {"next_batch": str(number), "rooms": {"join": {ROOM: room}}})
        else:
            super().do_GET()

    def do_PUT(self):  # noqa: N802
        path = unquote(urlsplit(self.path).path)
        body = self.read_body()
        if path.startswith(f"/_matrix/client/v3/rooms/{ROOM}/send/m.room.message/"):
            self.server.outbox.put(body)
            self.reply(200, {"event_id": "$bot-" + path.rsplit("/", 1)[-1]})
        elif path == f"/_matrix/client/v3/rooms/{ROOM}/typing/{BOT}":
            self.reply(200, {})
        else:
            if "/send/" in path:
                self.server.strays.append((path, body))
            self.reply(404, {})

    def do_POST(self):  # noqa: N802
        if urlsplit(self.path).path != "/v1/responses":
            self.reply(404, {})
            return
        body = self.read_body()
        if body.get("model") != MODEL:
            self.reply(400, {"error": {"message": "unexpected fixture model"}})
            return
        self.server.requests.append(body)
        number = len(self.server.requests)
        final = self.server.slow and model_saw_phone(body, FINAL_INSTRUCTION)
        slow = self.server.slow and not final and model_saw_phone(body, PHONE_TEXT)
        output = PARTIAL if slow else FINAL if final else ANSWER
        item = {"type": "message", "id": f"msg_{number}", "role": "assistant", "content": []}
        response = {"id": f"resp_{number}"}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            self.send_event("response.created", response=response)
            self.send_event("response.output_item.added", output_index=0, item=item)
            self.send_event(
                "response.output_text.delta",
                item_id=item["id"],
                output_index=0,
                content_index=0,
                delta=output,
            )
            if slow:
                # The model never finishes this response. SSE comments keep the connection live
                # and let the fixture observe the app-server closing it after the bridge interrupts.
                while not self.server.stopping.wait(0.1):
                    self.wfile.write(b": waiting\n\n")
                    self.wfile.flush()
                return
            item["content"] = [{"type": "output_text", "text": output, "annotations": []}]
            self.send_event("response.output_item.done", item=item)
            self.send_event("response.completed", response=response)
        except (BrokenPipeError, ConnectionResetError):
            if slow:
                self.server.interrupted.set()

    def read_body(self):
        return json.loads(self.rfile.read(int(self.headers["Content-Length"])))

    def send_event(self, kind, **fields):
        data = json.dumps({"type": kind, **fields}).encode()
        self.wfile.write(b"data: " + data + b"\n\n")
        self.wfile.flush()


@contextmanager
def endpoint(claim, *, slow, handler=MessengerEndpoint):
    with ThreadingHTTPServer(("localhost", 0), handler) as server:
        server.slow = slow
        server.seen = []
        server.requests = []
        server.inbox = Queue()
        server.outbox = Queue()
        server.strays = []  # (path, body) of each message to another room
        server.broken = []  # the questions whose answer the app-server hung up on
        server.interrupted = Event()
        server.stopping = Event()
        web_port = claim()
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server, web_port
            assert not server.strays, "the bridge wrote to a room that nobody asked in"
        finally:
            server.stopping.set()
            server.shutdown()
            thread.join()


@contextmanager
def foreground(binary, args, home, env):
    with (home / f"{args[0]}.log").open("w") as log:
        proc = subprocess.Popen(
            [binary, *args],
            env=env,
            cwd=home,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
            start_new_session=True,
        )
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            # The web process owns the app-server. Reap any surviving member of this test's
            # process group if startup or shutdown failed.
            with suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)

            print_log_tail(home / f"{args[0]}.log")
            if args[0] == "web":
                print_log_tail(home / ".ragon" / "web" / "app-server.log")


def print_log_tail(path):
    if path.exists():
        print(f"{path.name}:\n" + "\n".join(path.read_text().splitlines()[-12:]))


def wait_for_web(web, state):
    deadline = time.monotonic() + 15
    ready = state / "server.json"
    while time.monotonic() < deadline:
        assert web.poll() is None, "the release web server exited during startup"
        if ready.is_file():
            assert json.loads(ready.read_text())["pid"] == web.pid
            return
        time.sleep(0.05)
    pytest.fail("the release web server did not start")


def wait_for_bridge(server):
    # This read-only command goes through the bridge's live, initialized link. A retry is
    # allowed during setup only. The actual test message below is sent exactly once.
    deadline = time.monotonic() + 20
    number = 0
    while time.monotonic() < deadline:
        number += 1
        server.inbox.put((number, "/auto list"))
        try:
            reply = server.outbox.get(timeout=2)
        except Empty:
            continue
        body = str(reply.get("body"))
        if body == "No scheduled automations.":
            return number + 1
        # Automations are compiled for Linux only; elsewhere their absence is the link's own answer.
        if sys.platform != "linux" and "automations are not built into this ragon web" in body:
            return number + 1
    pytest.fail("the Matrix bridge did not initialize its app-server link")


def answer_from_phone(server, seconds):
    deadline = time.monotonic() + seconds
    observed = []
    while time.monotonic() < deadline:
        try:
            message = server.outbox.get(timeout=max(0, deadline - time.monotonic()))
        except Empty:
            break
        if message.get("msgtype") == "m.text":
            return message["body"]
        observed.append(message.get("body"))
        if message.get("body", "").startswith(("Could not", "I could not")):
            break
    pytest.fail(f"No answer reached the phone; notices: {observed!r}")


def model_saw_phone(request, text):
    return any(
        item.get("role") == "user"
        and any(text in (part.get("text") or "") for part in item.get("content", []))
        for item in request["input"]
    )


@pytest.mark.parametrize("slow", [False, True], ids=["answer", "time-limit"])
def test_phone_message_round_trip(claim, tmp_path, slow):
    binary_name = os.environ.get("RAGON_MESSENGER_BIN")
    if not binary_name:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("RAGON_RELEASE_GATE=1 but RAGON_MESSENGER_BIN names no built ragon")
        pytest.skip("set RAGON_MESSENGER_BIN to the release executable")
    binary = tmp_path / "ragon"
    shutil.copy2(Path(binary_name).resolve(strict=True), binary)
    home = tmp_path / "home"
    codex_home = home / ".ragon"
    chat = codex_home / "chat"
    chat.mkdir(parents=True)
    config = home / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[chat]\nanswer_seconds = 3\n" if slow else "[chat]\n")
    (chat / "matrix-state.json").write_text(
        json.dumps(
            {
                "rooms": {PHONE: ROOM},
                "next_batch": "initial",
            }
        )
    )
    with ExitStack() as stack:
        runtime = stack.enter_context(TemporaryDirectory(prefix="ragon-msg-"))
        server, port = stack.enter_context(endpoint(claim, slow=slow))
        (chat / "matrix.json").write_text(
            json.dumps(
                {
                    "homeserver": f"http://{server.server_address[0]}:{server.server_port}",
                    "server_name": "example.test",
                    "user_id": BOT,
                    "access_token": "fixture",
                    "allowed": [PHONE],
                }
            )
        )
        env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(codex_home),
            "XDG_RUNTIME_DIR": runtime,
            "DREAMFERENCE_VLLM_HOST": f"http://{server.server_address[0]}:{server.server_port}",
            "DREAMFERENCE_CONFIG_PATH": str(config),
            "DREAMFERENCE_RAGON_AIRGAPPED": "on",
            "DREAMFERENCE_RAGON_GMAIL": "false",
        }
        web = stack.enter_context(
            foreground(binary, ["web", "serve", "--port", str(port)], home, env)
        )
        wait_for_web(web, codex_home / "web")
        stack.enter_context(foreground(binary, ["chat", "serve"], home, env))
        number = wait_for_bridge(server)
        server.inbox.put((number, PHONE_TEXT))

        if slow:
            # The configured 3 s limit precedes the bridge's 30 s steering grace.
            answer = answer_from_phone(server, 50)
            assert answer == PARTIAL + "\n\n_(cut off: this answer has taken 3 s)_"
            assert server.interrupted.wait(timeout=3), "the long model stream stayed open"
            assert answer_from_phone(server, 15) == FINAL
        else:
            assert answer_from_phone(server, 15) == ANSWER
        assert server.requests, "the app-server sent no request to the model"
        assert any(model_saw_phone(request, PHONE_TEXT) for request in server.requests), (
            "the model did not receive the phone text as user input"
        )
