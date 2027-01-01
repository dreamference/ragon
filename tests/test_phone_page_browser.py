"""The phone page in a real browser, against a live session on a real node (tracker #867).

`ragon web serve`, its app-server, the accounts service and the primary's gate are the product's own;
only the model is a stand-in, which asks to run the command the person typed outside the sandbox. A
signed-in phone attaches to the session, leaves during the approval, comes back and answers once: the
command runs once. A tab that still shows a settled request cannot settle the newer one with it. The cloud
form makes a task at the gate, and the page's switch (`ragon web phone on|off`) is off by default.

On the public front (`ragon-admin web public enable`) the page loads, and its session list and its cloud
form are tested over TLS under the public name.

Gated like tests/test_accounts_page_browser.py.
"""

from __future__ import annotations

import asyncio
import base64
import datetime
import hashlib
import json
import os
import queue
import re
import shutil
import socket
import ssl
import struct
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue
from typing import Any

import pytest

from dreamference.vllm_server import model_gate_cloud as cloud
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import LOOPBACK_NAME, ModelGateTls
from tests import test_stale_model_e2e as agents
from tests.test_accounts_page_browser import (  # noqa: F401 - the gate and the shared helpers
    NODE,
    PASSWORD,
    PLAYWRIGHT_DIR,
    RAGON,
    pytestmark,
    stack,
)
from tests.test_automation_run_one_real_app_server import StandIn, event

DRIVER = Path(__file__).with_name("phone_page_driver.js")
RUN = re.compile(r"run (\w+): (.+)")
NAME = "ragon-test.dreamference.ai"
ROUTE_SECRET = b"0123456789abcdef" * 4
# The node's loopback port that the relay box's tunnel reaches (public_wiring.rs, TLS_PORT).
FRONT_PORT = 3443
# Longer than the driver's own limit for a step (90 s) and for the page's text after it (5 s).
ANSWER_SECONDS = 150

REFUSED_PROMPT = "fixture request that the model rejects"
REFUSAL = "fixture model refused the turn"


class FailedTurnNotShownError(AssertionError):
    """The node sent its failed turn to the phone without a visible error."""


class ExpiredNotificationStillEnabledError(AssertionError):
    """The phone still claims delivery after its node refused the expired sign-in."""


class Model(StandIn):
    """Asks to run `run NAME: COMMAND` outside the sandbox, then says how that ended."""

    def do_POST(self) -> None:  # noqa: N802
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        items = [item for item in body.get("input", []) if isinstance(item, dict)]
        if any(
            part.get("text") == REFUSED_PROMPT
            for item in items
            if item.get("role") == "user"
            for part in item.get("content") or []
        ):
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"error": {"message": REFUSAL}}).encode())
            return
        asked = [
            RUN.fullmatch(part.get("text", ""))
            for item in items
            if item.get("role") == "user"
            for part in item.get("content") or []
        ]
        wanted = next((match for match in reversed(asked) if match), None)
        outputs = {
            item["call_id"]: json.dumps(item["output"])
            for item in items
            if item.get("type") == "function_call_output"
        }
        text = "ready"
        item: dict[str, Any] | None = None
        if wanted:
            name, command = wanted.groups()
            if name in outputs:
                self.server.told[name] = outputs[name]  # type: ignore[attr-defined]
                text = f"ended {name}"
            else:
                names = {tool.get("name") for tool in body.get("tools", [])}
                tool, key = (
                    ("exec_command", "cmd")
                    if "exec_command" in names
                    else ("shell_command", "command")
                )
                arguments = {
                    key: command,
                    "sandbox_permissions": "require_escalated",
                    "justification": f"for {name}",
                }
                item = {
                    "type": "function_call",
                    "id": f"fc-{name}",
                    "call_id": name,
                    "name": tool,
                    "arguments": json.dumps(arguments),
                }
        delta = [] if item else [event("response.output_text.delta", item_id="msg", delta=text)]
        said = {
            "type": "message",
            "id": "msg",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        }
        usage = {"input_tokens": 5, "output_tokens": 3, "total_tokens": 8}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        started = {**said, "content": []}
        for chunk in (
            event("response.created", response={"id": "r"}),
            *([] if item else [event("response.output_item.added", output_index=0, item=started)]),
            *delta,
            event("response.output_item.done", output_index=0, item=item or said),
            event("response.completed", response={"id": "r", "usage": usage}),
        ):
            self.wfile.write(chunk)


@pytest.fixture(autouse=True)
def model(monkeypatch: pytest.MonkeyPatch) -> Iterator[ThreadingHTTPServer]:
    """The node's model server, and a runtime folder of the test's own for the app-server's socket."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.told = {}  # type: ignore[attr-defined]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{server.server_address[1]}")
    runtime = tempfile.mkdtemp(prefix="phone-")
    monkeypatch.setenv("XDG_RUNTIME_DIR", runtime)
    yield server
    server.shutdown()
    server.server_close()
    shutil.rmtree(runtime, ignore_errors=True)


def session(home: Path, folder: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A session of `home` in `folder` that asks before it leaves its sandbox."""
    folder.mkdir()
    # Asked for the air-gap level, the page's server runs the installed `ragon`; none reads as on.
    installed = home / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
    installed.parent.mkdir(parents=True)
    installed.symlink_to(RAGON)
    monkeypatch.setattr(agents, "RAGON_BIN", RAGON)
    agent = agents.AppServer(home, folder, os.environ["DREAMFERENCE_VLLM_HOST"])
    try:
        asks = {"cwd": str(folder), "approvalPolicy": "on-request", "sandbox": "read-only"}
        thread = agent.request("thread/start", asks)["thread"]["id"]
        assert agent.turn(thread)["status"] == "completed"
    finally:
        agent.close()


def switch(home: Path, *words: str) -> None:
    subprocess.run(
        [RAGON, "web", "phone", *words],
        env={**os.environ, "HOME": str(home)},
        check=True,
        timeout=60,
    )


def enable_notifications(home: Path) -> None:
    switch(home, "on")
    config = home / ".ragon" / "config.toml"
    text = config.read_text(encoding="utf-8")
    config.write_text(
        text.replace("[features]\n", "[features]\nremote_sessions = true\n", 1),
        encoding="utf-8",
    )


def own_primary(home: Path) -> Path:
    """Makes the machine of `home` the primary whose tokens `stack` signs: its id and its certificate."""
    settings = home / ".config" / "dreamference"
    settings.mkdir(parents=True, exist_ok=True)
    (settings / "node-id").write_text("node-1\n", encoding="utf-8")
    folder = home / ".local" / "share" / "dreamference" / "tls"
    return Path(ModelGateTls.ensure(folder, [LOOPBACK_NAME, "127.0.0.1"]))


def sign_in_node(home: Path, gate: int) -> None:
    """`ragon login` on the node, at the primary's gate: a cloud task goes out as this sign-in."""
    origin = f"https://{LOOPBACK_NAME}:{gate}"
    env = {**os.environ, "HOME": str(home), "DREAMFERENCE_VLLM_HOST": origin}
    authority = ssl.PEM_cert_to_DER_cert((own_primary(home) / "ca.pem").read_text())
    confirmed = ["--fingerprint", hashlib.sha256(authority).hexdigest()]
    words = [RAGON, "login", "--username", "alice", "--password-stdin", *confirmed]
    done = subprocess.run(
        words, input=PASSWORD + "\n", env=env, capture_output=True, text=True, timeout=90
    )
    assert done.returncode == 0, done.stderr[-800:]


class Browser:
    """One browser; each call is one step of the driver in one tab."""

    def __init__(self, base: str, **front: str) -> None:
        env = {
            **os.environ,
            "BASE": base,
            "NODE_PATH": str(Path(PLAYWRIGHT_DIR) / "node_modules"),
            **front,
        }
        assert NODE is not None
        self.process = subprocess.Popen(
            [NODE, str(DRIVER)], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        self.answers: queue.Queue[str] = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        """The driver's answers, and an empty one at its end."""
        assert self.process.stdout is not None
        for line in self.process.stdout:
            self.answers.put(line)
        self.answers.put("")

    def __call__(self, do: str, tab: str = "phone", **step: Any) -> Any:
        assert self.process.stdin is not None
        self.process.stdin.write(json.dumps({"do": do, "tab": tab, **step}) + "\n")
        self.process.stdin.flush()
        try:
            line = self.answers.get(timeout=ANSWER_SECONDS)
        except queue.Empty:
            self.process.kill()
            raise AssertionError(
                f"no answer within {ANSWER_SECONDS} s to the step {do} in the tab {tab}"
            ) from None
        assert line, f"the browser ended at the step {do} in the tab {tab}"
        answer = json.loads(line)
        assert "error" not in answer, f"{answer['error']}\nthe page showed: {answer['page']}"
        return answer["ok"]

    def attach(self, tab: str = "phone") -> None:
        """Opens the phone page and the node's one session, as a person does."""
        assert self("go", tab, to="/phone") == 200
        self("click", tab, at="#sessions button", text="hi")
        self("see", tab, at="#title", text="hi")

    def say(self, text: str, tab: str = "phone") -> None:
        self("fill", tab, at="#say", text=text)
        self("click", tab, at="#send")


@contextmanager
def browser(base: str, **front: str) -> Iterator[Browser]:
    opened = Browser(base, **front)
    try:
        yield opened
    finally:
        assert opened.process.stdin is not None
        opened.process.stdin.close()
        try:
            opened.process.wait(20)
        except subprocess.TimeoutExpired:
            opened.process.kill()
            opened.process.wait(5)


@pytest.fixture
def phone(
    stack: dict[str, Any],  # noqa: F811
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    request: pytest.FixtureRequest,
) -> Iterator[Browser]:
    """A phone signed in at a node with one session; the page's switch is as the node leaves it."""
    session(tmp_path / "home", tmp_path / "project", monkeypatch)
    channel = getattr(request, "param", "")
    with browser(stack["base"], CHROMIUM_CHANNEL=channel) as opened:
        opened("open")
        if channel:
            opened("go", to="/")
            assert opened("ask", method="GET", to="/phone") in (401, 404)
        else:
            assert opened("go", to="/phone") in (401, 404)
            opened("go", to="/")
        assert opened("signIn", user="alice", password=PASSWORD) == 200
        yield opened


def until(what: str, holds: Callable[[], bool], seconds: float = 30) -> None:
    deadline = time.monotonic() + seconds
    while not holds():
        assert time.monotonic() < deadline, f"not within {seconds:.0f} s: {what}"
        time.sleep(0.05)


def lines(file: Path) -> list[str]:
    return file.read_text().splitlines() if file.exists() else []


@pytest.mark.xfail(
    strict=True,
    raises=FailedTurnNotShownError,
    reason="bug #7145 P01: a failed turn's reason is missing from the conversation",
)
def test_a_failed_turn_shows_its_model_error(phone: Browser, tmp_path: Path) -> None:
    switch(tmp_path / "home", "on")
    phone.attach()
    failure = phone("refuseTurn", text=REFUSED_PROMPT)
    assert REFUSAL in failure
    if not phone("hasText", at="#log", text=REFUSAL):
        raise FailedTurnNotShownError(failure)


def test_an_approval_left_open_is_answered_once_after_the_phone_comes_back(
    phone: Browser, model: ThreadingHTTPServer, tmp_path: Path
) -> None:
    ran = tmp_path / "ran.txt"
    switch(tmp_path / "home", "on")
    phone.attach()
    phone.say(f"run first: echo first >> {ran}")
    phone("see", at="#approvals .card", text="echo first")
    assert phone("go", to="/account") == 200  # the person leaves the page during the approval
    phone.attach()
    assert "echo first" in phone("see", at="#approvals .card", text="echo first")
    assert lines(ran) == []  # nothing ran, and nothing was settled, by leaving
    phone("click", at="#approvals button", text="Approve")
    phone("see", at="#log", text="ended first")
    assert phone("count", at="#approvals .card") == 0
    phone("close")
    assert lines(ran) == ["first"]
    assert "first" in model.told  # type: ignore[attr-defined]
    # The session goes on without that phone, and nothing asks again.
    phone("open", "later")
    phone.attach("later")
    phone.say(f"run second: echo second >> {ran}", "later")
    phone("see", "later", at="#approvals .card", text="echo second")
    assert phone("count", "later", at="#approvals .card") == 1
    phone("click", "later", at="#approvals button", text="Decline")
    until("the model heard of the decline", lambda: "second" in model.told)  # type: ignore[attr-defined]
    assert lines(ran) == ["first"]


def test_a_stale_answer_does_not_settle_a_newer_request(
    phone: Browser, model: ThreadingHTTPServer, tmp_path: Path
) -> None:
    ran = tmp_path / "ran.txt"
    switch(tmp_path / "home", "on")
    phone("open", "stale", deaf=True)
    phone.attach("stale")
    phone.attach()
    phone.say(f"run first: echo first >> {ran}")
    phone("see", "stale", at="#approvals .card", text="echo first")
    phone("see", at="#approvals .card", text="echo first")
    phone("click", at="#approvals button", text="Decline")
    until("the model heard of the decline", lambda: "first" in model.told)  # type: ignore[attr-defined]
    phone.say(f"run second: echo second >> {ran}")
    phone("see", at="#approvals .card", text="echo second")
    # The other tab still shows the settled request. Its step is over, so it can only be declined, and
    # that answer names the settled one.
    stale = "#approvals .card:has-text('echo first') button"
    phone("see", "stale", at="#approvals .card", text="cannot be approved from this page")
    assert phone("count", "stale", at=f"{stale}:has-text('Approve')") == 0
    phone("click", "stale", at=stale, text="Decline")
    phone("gone", "stale", at="#approvals .card .note", text="Sending")
    # The node has read the stale answer, and this tab has all that the node sent because of it.
    phone("refreshed", "stale")
    phone("refreshed")
    phone("see", at="#approvals .card", text="echo second")
    assert "second" not in model.told  # type: ignore[attr-defined]
    phone("click", at="#approvals button", text="Decline")
    until("the model heard of the decline", lambda: "second" in model.told)  # type: ignore[attr-defined]
    assert lines(ran) == []


def test_the_page_is_off_until_it_is_switched_on_and_off_again_after(
    phone: Browser, tmp_path: Path
) -> None:
    routes = [
        ("GET", "/phone"),
        ("GET", "/phone.js"),
        ("GET", "/api/phone/route"),
        ("POST", "/api/phone/cloud-task"),
    ]

    def answers() -> list[int]:
        return [phone("ask", method=method, to=to) for method, to in routes]

    assert answers() == [404] * 4
    assert phone("go", to="/phone") == 404
    phone("go", to="/")
    own_primary(tmp_path / "home")
    switch(tmp_path / "home", "on")
    assert answers() == [200, 200, 200, 400]  # the last: an empty form
    phone.attach()
    switch(tmp_path / "home", "off")
    assert answers() == [404] * 4
    assert phone("go", to="/account") == 200  # the rest of the node's pages stay


@contextmanager
def primary(
    accounts: str, state: Path, model_server: ThreadingHTTPServer, home: Path
) -> Iterator[tuple[int, str]]:
    """The primary's gate with cloud tasks on and one environment: its port and the environment's id."""
    state.mkdir()
    node = {"node_id": "node-1", "name": "box", "accounts": True}
    (state / "node.json").write_text(json.dumps(node), encoding="utf-8")
    (state / cloud.CLOUD_FILE).write_text(json.dumps({"enabled": True, "host": "linux"}))
    environment = cloud.CloudTasks(str(state)).add_environment(
        "acme", "https://forge.example/acme/repo.git"
    )
    assert environment
    host, port = accounts.removeprefix("http://").split(":")
    loop = asyncio.new_event_loop()
    gate = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", model_server.server_address[1]),
        str(state),
        accounts=(host, int(port)),
        tls_dir=str(own_primary(home)),
    )
    listening = loop.run_until_complete(gate.start())
    running = threading.Thread(target=loop.run_forever, daemon=True)
    running.start()
    try:
        yield listening, environment
    finally:
        assert gate.server is not None
        loop.call_soon_threadsafe(gate.server.close)
        loop.call_soon_threadsafe(loop.stop)
        running.join(10)


def tasks(state: Path) -> dict[str, dict[str, Any]]:
    return cloud.CloudTasks(str(state)).load()["tasks"]


def unsigned(port: int, home: Path) -> int:
    """The gate's answer to a create without a credential."""
    request = urllib.request.Request(
        f"https://{LOOPBACK_NAME}:{port}/backend-api/wham/tasks", data=b"{}", method="POST"
    )
    trusted = ssl.create_default_context(cafile=str(own_primary(home) / "ca.pem"))
    with pytest.raises(urllib.error.HTTPError) as refused:
        urllib.request.urlopen(request, timeout=10, context=trusted)
    return refused.value.code


def test_the_cloud_form_starts_a_task_of_the_signed_in_account_at_the_primary(
    phone: Browser,
    stack: dict[str, Any],  # noqa: F811
    model: ThreadingHTTPServer,
    tmp_path: Path,
) -> None:
    state = tmp_path / "gate"
    with primary(stack["accounts"], state, model, tmp_path / "home") as (port, environment):
        assert unsigned(port, tmp_path / "home") == 401
        assert tasks(state) == {}
        switch(tmp_path / "home", "on", "--primary", f"127.0.0.1:{port}")
        assert phone("go", to="/phone") == 200
        phone("see", at="#route", text="Connected by lan")
        phone("fill", at="#env", text=environment)
        phone("fill", at="#prompt", text="add a line")
        phone("click", at="#task")
        phone("see", at="#taskout", text="This node is not signed in for cloud tasks")
        assert tasks(state) == {}
        sign_in_node(tmp_path / "home", port)
        assert phone("post", at="#task", to="/api/phone/cloud-task") == 200
        said = phone("see", at="#taskout", text="Started: ")
        # Another environment is the gate's own refusal, shown on the page.
        phone("fill", at="#env", text="env_unknown")
        phone("click", at="#task")
        phone("see", at="#taskout", text="Unknown environment")
        ((identifier, task),) = tasks(state).items()
    assert said == f"Started: {identifier}"
    assert (task["user"], task["prompt"]) == ("alice", "add a line")


# -- the public front ----------------------------------------------------------------------------


def private(file: Path, data: bytes) -> None:
    file.parent.mkdir(parents=True, exist_ok=True)
    file.touch(mode=0o600)
    file.write_bytes(data)


def publish(home: Path) -> str:
    """Leaves `home` as `ragon-admin web public enable --staging` does; returns the certificate's key hash.

    The certificate is made here, and the browser accepts it by that hash alone.
    """
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec

    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, NAME)])
    now = datetime.datetime.now(datetime.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=30))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName(NAME)]), critical=False)
        .sign(key, hashes.SHA256())
    )
    encoding = serialization.Encoding
    pem = key.private_bytes(
        encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
    ) + certificate.public_bytes(encoding.PEM)
    config = home / ".config" / "dreamference"
    store = config / "web-public"
    private(store / "staging" / NAME / "serving.pem", pem)
    private(store / "names.json", json.dumps({"project": NAME, "own": None}).encode())
    store.chmod(0o700)
    private(
        config / "web-public.toml", f'enabled = true\nname = "{NAME}"\nstaging = true\n'.encode()
    )
    private(config / "web-public.resume", b"1")
    private(config / "remote" / "public" / "route-secret", ROUTE_SECRET)
    public = key.public_key().public_bytes(
        encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    digest = hashes.Hash(hashes.SHA256())
    digest.update(public)
    return base64.b64encode(digest.finalize()).decode()


@contextmanager
def relay() -> Iterator[int]:
    """The relay box: each connection goes on to the node behind the PROXY header; yields its port."""
    header = (
        b"\r\n\r\n\0\r\nQUIT\n" + bytes([0x21, 0x11]) + struct.pack(">H", 15 + len(ROUTE_SECRET))
    )
    header += bytes([203, 0, 113, 7, 10, 0, 0, 1]) + struct.pack(">HH", 40000, 443)
    header += struct.pack(">BH", 0x05, len(ROUTE_SECRET)) + ROUTE_SECRET

    def pump(source: socket.socket, sink: socket.socket) -> None:
        with suppress(OSError):
            while data := source.recv(65536):
                sink.sendall(data)
        with suppress(OSError):
            sink.shutdown(socket.SHUT_WR)

    def accept() -> None:
        with suppress(OSError):
            while True:
                caller = listener.accept()[0]
                node = socket.create_connection(("127.0.0.1", FRONT_PORT))
                node.sendall(header)
                for pair in ((caller, node), (node, caller)):
                    threading.Thread(target=pump, args=pair, daemon=True).start()

    with socket.create_server(("127.0.0.1", 0)) as listener:
        threading.Thread(target=accept, daemon=True).start()
        yield listener.getsockname()[1]


def test_a_reset_account_can_open_its_session_from_a_phone(
    stack: dict[str, Any],  # noqa: F811
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    home = tmp_path / "home"
    session(home, tmp_path / "project", monkeypatch)
    switch(home, "on")
    store = stack["store"]
    temporary_password = store.reset_password("alice")
    new_password = "replacement-password-long-enough"
    with browser(stack["base"]) as opened:
        opened("open")
        assert opened("go", to="/phone") == 401
        opened("go", to="/")
        assert (
            opened(
                "replacePassword", user="alice", temporary=temporary_password, password=new_password
            )
            == 200
        )
        assert not store.user_by_name("alice")["must_change"]
        opened.attach()


@pytest.mark.parametrize("phone", ["chromium"], indirect=True)
@pytest.mark.parametrize("provider", ["available", "offline"])
def test_notify_registers_the_real_phone_worker(
    phone: Browser,
    tmp_path: Path,
    provider: str,
) -> None:
    enable_notifications(tmp_path / "home")
    phone("open", "notify", pushFixture=provider)
    phone.attach("notify")
    if provider == "available":
        assert phone("post", "notify", at="#notify", to="/api/phone/push") == 200
        phone("see", "notify", at="#notify", text="Stop notifying me")
        assert phone("text", "notify", at="#notifyout") == ""
    else:
        phone("click", "notify", at="#notify", text="Notify me")
        phone("see", "notify", at="#notifyout", text="fixture push provider is unavailable")
        phone("see", "notify", at="#notifyout", text="Only while this page runs in the background")
    assert phone("worker", "notify") == {"scope": "/phone", "script": "/phone-sw.js"}
    assert phone("post", "notify", at="#notify", to="/api/phone/push", method="DELETE") == 200


@pytest.mark.parametrize("phone", ["chromium"], indirect=True)
@pytest.mark.xfail(
    strict=True,
    raises=ExpiredNotificationStillEnabledError,
    reason="bug #7147 P16: the open page still advertises notifications after a refused sign-in",
)
def test_notification_status_updates_when_the_open_phone_is_signed_out(
    phone: Browser,
    stack: dict[str, Any],  # noqa: F811
    tmp_path: Path,
) -> None:
    enable_notifications(tmp_path / "home")
    phone("open", "notify", pushFixture="available")
    phone.attach("notify")
    assert phone("post", "notify", at="#notify", to="/api/phone/push") == 200
    phone("see", "notify", at="#notify", text="Stop notifying me")

    stack["store"].reset_password("alice")
    assert phone("ask", "notify", method="GET", to="/api/phone/push") in (401, 403)
    phone("tapNotification", "notify")
    phone("see", "notify", at="#route", text="That session cannot be opened")
    if "Stop notifying me" in phone("text", "notify", at="#notify"):
        raise ExpiredNotificationStillEnabledError(
            "The notification switch still says Stop notifying me"
        )


@pytest.fixture
def restartable_node(
    claim,
    stack: dict[str, Any],  # noqa: F811
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[tuple[str, Path, str, Callable[[], None]]]:
    """A second web process on the fixture accounts service, with LAN and public listeners."""
    home = tmp_path / "public"
    served = home / ".ragon" / "web"
    served.mkdir(parents=True)
    alice = {"user_id": stack["store"].user_by_name("alice")["user_id"], "username": "alice"}
    (served / "served-account.json").write_text(json.dumps(alice))
    session(home, tmp_path / "project", monkeypatch)
    switch(home, "on")
    (served / "phone-internet").touch()
    key = publish(home)
    port = stack["accounts"].rsplit(":", 1)[1]
    log = tmp_path / "public.log"
    web_port = claim()

    def start_web() -> subprocess.Popen[bytes]:
        with log.open("w") as out:
            return subprocess.Popen(
                [RAGON, "web", "serve", "--port", str(web_port), "--accounts-port", port],
                env={**os.environ, "HOME": str(home), "RAGON_ACCOUNTS_URL": stack["accounts"]},
                stdout=out,
                stderr=out,
            )

    def ready() -> None:
        until(f"the public page: {log}", lambda: f"Public page for {NAME}" in log.read_text())

    def stop_web() -> None:
        web.terminate()
        web.wait(20)

    def restart() -> None:
        nonlocal web
        stop_web()
        web = start_web()
        ready()

    web = start_web()
    try:
        ready()
        yield f"http://127.0.0.1:{web_port}", home, key, restart
    finally:
        stop_web()


@pytest.fixture
def outside(
    restartable_node: tuple[str, Path, str, Callable[[], None]],
) -> Iterator[tuple[Browser, Path, Callable[[], None]]]:
    """A phone signed in through the public relay."""
    _, home, key, restart = restartable_node
    with relay() as at:
        rules = f"MAP {NAME} 127.0.0.1:{at}"
        with browser(f"https://{NAME}", FRONT_RULES=rules, FRONT_KEY=key) as opened:
            opened("open")
            assert opened("go", to="/phone") == 401
            opened("go", to="/")
            assert opened("signIn", user="alice", password=PASSWORD) == 200
            assert opened("go", to="/phone") == 200
            opened("see", at="#route", text="")
            yield opened, home, restart


def test_a_remembered_phone_subscription_registers_again_after_web_restarts(
    restartable_node: tuple[str, Path, str, Callable[[], None]],
) -> None:
    base, home, _, restart = restartable_node
    enable_notifications(home)
    with browser(base, CHROMIUM_CHANNEL="chromium") as opened:
        opened("open", pushFixture="available")
        opened("go", to="/")
        assert opened("signIn", user="alice", password=PASSWORD) == 200
        opened.attach()
        assert opened("post", at="#notify", to="/api/phone/push") == 200
        opened("see", at="#notify", text="Stop notifying me")
        restart()
        opened("see", at="#route", text="Disconnected")
        assert opened("reopenWithSubscription") == 200
        opened("see", at="#notify", text="Stop notifying me")
        assert opened("worker") == {"scope": "/phone", "script": "/phone-sw.js"}
        assert opened("post", at="#notify", to="/api/phone/push", method="DELETE") == 200


@pytest.fixture
def local_push_receiver(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """Receive only fixture subscriptions in the isolated network namespace."""
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric import ec

    from tests.enterprise_certificates import make_certificates

    host = "fcm.googleapis.com"
    assert socket.gethostbyname(host) == "127.0.0.1"
    ca, cert, key = make_certificates(tmp_path, host)
    ca_file = tmp_path / "push-ca.pem"
    ca_file.write_text(ca)
    monkeypatch.setenv("SSL_CERT_FILE", str(ca_file))
    receiver = ec.generate_private_key(ec.SECP256R1())
    public = receiver.public_key().public_bytes(
        serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint
    )
    received: Queue[tuple[str, str | None, bytes]] = Queue()

    class Receiver(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            size = int(self.headers["Content-Length"])
            body = self.rfile.read(size)
            received.put((self.path, self.headers.get("Content-Encoding"), body))
            self.send_response(201)
            self.send_header("Content-Length", "0")
            self.end_headers()

    with ThreadingHTTPServer(("127.0.0.1", 443), Receiver) as server:
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield received, receiver, public
        finally:
            server.shutdown()
            worker.join(timeout=5)


class ColdRestartPushMissingError(AssertionError):
    """The subscription was restored after restart but no approval push arrived."""


@pytest.mark.skipif(
    os.environ.get("RAGON_E2E_LOCAL_PUSH") != "1",
    reason="requires the isolated loopback push receiver from runs/7147.sh",
)
@pytest.mark.parametrize(
    "start_session_first",
    [
        pytest.param(True, id="session-ready"),
        pytest.param(
            False,
            id="cold-restart",
            marks=pytest.mark.xfail(
                strict=True,
                raises=ColdRestartPushMissingError,
                reason="bug #7147 P07: cold restart loses an approval push after re-registration",
            ),
        ),
    ],
)
def test_subscribed_phone_receives_live_approvals_and_turns_after_restart(
    local_push_receiver,
    restartable_node: tuple[str, Path, str, Callable[[], None]],
    tmp_path: Path,
    start_session_first: bool,
) -> None:
    base, home, _, restart = restartable_node
    enable_notifications(home)

    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.hazmat.primitives.ciphers.aead import AESGCM
    from cryptography.hazmat.primitives.kdf.hkdf import HKDF

    received, receiver, public = local_push_receiver

    def wait_for_delivery(kind: str) -> str:
        path, encoding, body = received.get(timeout=15)
        assert path == "/fcm/send/phone-page-fixture"
        assert encoding == "aes128gcm"
        salt, sender, record = body[:16], body[21:86], body[86:]
        assert body[20] == len(sender) == 65

        def derive(key: bytes, salt: bytes, info: bytes, length: int) -> bytes:
            return HKDF(algorithm=hashes.SHA256(), length=length, salt=salt, info=info).derive(key)

        shared = receiver.exchange(ec.ECDH(), ec.EllipticCurvePublicKey.from_encoded_point(ec.SECP256R1(), sender))
        auth = base64.urlsafe_b64decode("BTBZMqHH6r4Tts7J_aSIgg==")
        material = derive(shared, auth, b"WebPush: info\x00" + public + sender, 32)
        key = derive(material, salt, b"Content-Encoding: aes128gcm\x00", 16)
        nonce = derive(material, salt, b"Content-Encoding: nonce\x00", 12)
        plain = AESGCM(key).decrypt(nonce, record, None).rstrip(b"\x00")
        assert plain[-1:] == b"\x02"
        payload = json.loads(plain[:-1])
        thread = payload["thread"]
        assert isinstance(thread, str) and thread
        assert payload == {"v": 1, "host": None, "thread": thread, "kind": kind}
        return thread

    receiver_key = base64.urlsafe_b64encode(public).decode("ascii").rstrip("=")
    with browser(base, CHROMIUM_CHANNEL="chromium", PHONE_PUSH_RECEIVER_KEY=receiver_key) as opened:
        opened("open", pushFixture="available")
        opened("go", to="/")
        assert opened("signIn", user="alice", password=PASSWORD) == 200
        opened.attach()
        assert opened("post", at="#notify", to="/api/phone/push") == 200
        opened("see", at="#notify", text="Stop notifying me")
        assert received.empty()

        opened.say(f"run pushfirst: echo first >> {tmp_path / 'delivered.txt'}")
        opened("see", at="#approvals .card", text="echo first")
        thread = wait_for_delivery("approval")
        opened("click", at="#approvals button", text="Approve")
        opened("see", at="#log", text="ended pushfirst")
        assert wait_for_delivery("turn") == thread
        assert received.empty()

        restart()
        opened("see", at="#route", text="Disconnected")
        if start_session_first:
            opened("open", "ready")
            opened.attach("ready")
        assert opened("reopenWithSubscription") == 200
        opened("see", at="#notify", text="Stop notifying me")
        opened.attach()
        opened.say(f"run pushsecond: echo second >> {tmp_path / 'delivered.txt'}")
        opened("see", at="#approvals .card", text="echo second")
        try:
            assert wait_for_delivery("approval") == thread
        except Empty as exc:
            if start_session_first:
                raise
            raise ColdRestartPushMissingError("No approval push after cold restart") from exc
        assert received.empty()


def test_the_public_front_serves_the_phone_page_with_its_risk(
    outside: tuple[Browser, Path, Callable[[], None]],
) -> None:
    assert "internet route" in outside[0]("see", at="#risk", text="internet route")


def test_the_phone_page_lists_the_sessions_on_the_public_front(
    outside: tuple[Browser, Path, Callable[[], None]],
) -> None:
    # The first of the two to appear: the session, or the page's own word that it has no connection.
    shown = outside[0]("see", at="#sessions button, #route:has-text('Disconnected')", text="")
    assert "hi" in shown


def test_a_public_phone_can_approve_a_turn_and_read_the_answer(
    outside: tuple[Browser, Path, Callable[[], None]],
    tmp_path: Path,
) -> None:
    opened, _, _ = outside
    ran = tmp_path / "public-action.txt"
    opened.attach()
    opened.say(f"run public: echo public >> {ran}")
    opened("see", at="#approvals .card", text="echo public")
    assert lines(ran) == []
    opened("click", at="#approvals button", text="Approve")
    assert opened("see", at="#log", text="ended public").strip().endswith("ended public")
    assert opened("count", at="#approvals .card") == 0
    assert lines(ran) == ["public"]


def test_a_public_phone_reloads_after_a_web_restart_without_a_stale_approval(
    outside: tuple[Browser, Path, Callable[[], None]],
    tmp_path: Path,
) -> None:
    opened, _, restart = outside
    ran = tmp_path / "restart-action.txt"
    opened("open", "stale", deaf=True)
    opened.attach("stale")
    opened.attach()
    opened.say(f"run restart: echo stale >> {ran}")
    opened("see", "stale", at="#approvals .card", text="echo stale")
    opened("see", at="#approvals .card", text="echo stale")
    opened("click", at="#approvals button", text="Decline")
    opened("see", at="#log", text="ended restart")
    assert opened("count", "stale", at="#approvals .card") == 1
    restart()
    opened("see", "stale", at="#route", text="Disconnected")
    # The public front keeps its sessions in memory, so a restart requires signing in again.
    assert opened("go", "stale", to="/phone") == 401
    opened("go", "stale", to="/")
    assert opened("signIn", "stale", user="alice", password=PASSWORD) == 200
    opened.attach("stale")
    assert opened("count", "stale", at="#approvals .card") == 0
    assert lines(ran) == []


def test_the_cloud_form_starts_a_task_on_the_public_front(
    outside: tuple[Browser, Path, Callable[[], None]],
    stack: dict[str, Any],  # noqa: F811
    model: ThreadingHTTPServer,
    tmp_path: Path,
) -> None:
    opened, home, _ = outside
    state = tmp_path / "gate"
    with primary(stack["accounts"], state, model, home) as (port, environment):
        switch(home, "on", "--primary", f"127.0.0.1:{port}")
        sign_in_node(home, port)
        opened("fill", at="#env", text=environment)
        opened("fill", at="#prompt", text="add a line")
        assert opened("post", at="#task", to="/api/phone/cloud-task") == 200
        opened("see", at="#taskout", text="Started: ")
        assert [task["user"] for task in tasks(state).values()] == ["alice"]
