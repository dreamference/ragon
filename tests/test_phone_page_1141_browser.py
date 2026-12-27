"""Browser and real app-server regressions for tracker #1141 and merged #1221.

Exercises the built `ragon` binary (`ragon web serve`, `ragon app-server`, `ragon login`, and
`ragon web phone`), the real Python accounts service, the real primary `ModelGateService`, and a
real Chromium browser at the phone viewport (`390x844`) against a stand-in loopback model server:

1. A turn streaming more than 64 Ki characters trims `#log` to its tail and keeps `/phone`
   connected instead of dropping the WebSocket on overflow (#1141).
2. A question that `/phone` cannot answer (`item/tool/requestUserInput`) renders the waiting-
   elsewhere card without an Approve button and clears as soon as another app-server client answers
   it (#1141).
3. `ragon web phone` rejects a non-loopback `--primary` without enabling the page, keeps
   `phone-internet` absent, and configures the primary gate (#1141).
4. When the primary's recorded `auth.json` sign-in is past expiry, submitting a cloud task on
   `/phone` renews `auth.json` through the real `ragon app-server` (`account/read` with
   `refreshToken: true`) and creates the cloud task; when the refresh token is also invalid, task
   creation is refused without creating a task (#1221).
"""

from __future__ import annotations

import contextlib
import hashlib
import json
import os
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Iterator
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from tests import test_stale_model_e2e as agents
from tests.test_accounts_page_browser import (
    GATE,
    PASSWORD,
    RAGON,
    _free_port,
    pytestmark,  # noqa: F401
)
from tests.test_automation_run_one_real_app_server import StandIn, event
from tests.test_phone_page_browser import (
    RUN,
    Browser,
    browser,
    lines,
    primary,
    sign_in_node,
    switch,
    tasks,
)

QUESTION_ARGS: dict[str, Any] = {
    "questions": [
        {
            "id": "choice_1",
            "header": "Mode",
            "question": "Which option should run?",
            "options": [
                {"label": "Safe (Recommended)", "description": "Read-only check."},
                {"label": "Skip", "description": "Do nothing."},
            ],
        }
    ]
}


def _varied_chunks(tag: str, count: int = 320) -> list[str]:
    return [
        f"[{tag}:{idx:04d}:{hashlib.sha256(f'{tag}:{idx}'.encode()).hexdigest()}]\n"
        for idx in range(count)
    ]


def _plan_turn(
    body: dict[str, Any], told: dict[str, str]
) -> tuple[list[str], dict[str, Any] | None, str]:
    items = [entry for entry in body.get("input", []) if isinstance(entry, dict)]
    prompts = [
        str(part.get("text", ""))
        for entry in items
        if entry.get("role") == "user"
        for part in entry.get("content") or []
        if isinstance(part, dict)
    ]
    latest = prompts[-1] if prompts else ""
    outputs = {
        str(entry["call_id"]): json.dumps(entry["output"])
        for entry in items
        if entry.get("type") == "function_call_output"
    }
    matched = next((found for text in reversed(prompts) if (found := RUN.fullmatch(text))), None)
    if latest in ("long-part-1", "long-part-2", "long-part-3", "long-part-4"):
        prefix = ["HEAD-DROPPED-1141:\n"] if latest == "long-part-1" else []
        marker = ":TAIL-KEPT-1141" if latest == "long-part-4" else f":{latest}-done"
        deltas = prefix + _varied_chunks(latest, 320) + [marker]
        return deltas, None, "".join(deltas)
    if latest == "ask-elsewhere":
        if "ask-1141" in outputs:
            told["ask-1141"] = outputs["ask-1141"]
            return ["question-answered-1141"], None, "question-answered-1141"
        call = {
            "type": "function_call",
            "id": "fc-ask-1141",
            "call_id": "ask-1141",
            "name": "request_user_input",
            "arguments": json.dumps(QUESTION_ARGS),
        }
        return [], call, "ready"
    if matched is not None:
        name, command = matched.groups()
        if name in outputs:
            told[name] = outputs[name]
            return [f"ended {name}"], None, f"ended {name}"
        names = {tool.get("name") for tool in body.get("tools", [])}
        tool, key = (
            ("exec_command", "cmd") if "exec_command" in names else ("shell_command", "command")
        )
        args = {
            key: command,
            "sandbox_permissions": "require_escalated",
            "justification": f"for {name}",
        }
        call = {
            "type": "function_call",
            "id": f"fc-{name}",
            "call_id": name,
            "name": tool,
            "arguments": json.dumps(args),
        }
        return [], call, "ready"
    return ["ready"], None, "ready"


class Phone1141Model(StandIn):
    """Stand-in model streaming >64 Ki chars, asking user-input questions, and running commands."""

    def do_POST(self) -> None:  # noqa: N802
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length) or b"{}")
        deltas, tool_item, final_text = _plan_turn(body, self.server.told)  # type: ignore[attr-defined]
        said = {
            "type": "message",
            "id": "msg",
            "role": "assistant",
            "content": [{"type": "output_text", "text": final_text, "annotations": []}],
        }
        usage = {"input_tokens": 5, "output_tokens": 3, "total_tokens": 8}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunks: list[bytes] = [event("response.created", response={"id": "r"})]
        if tool_item is None:
            chunks.append(
                event("response.output_item.added", output_index=0, item={**said, "content": []})
            )
            chunks.extend(
                event("response.output_text.delta", item_id="msg", delta=piece) for piece in deltas
            )
            chunks.append(event("response.output_item.done", output_index=0, item=said))
        else:
            chunks.append(event("response.output_item.done", output_index=0, item=tool_item))
        chunks.append(event("response.completed", response={"id": "r", "usage": usage}))
        for chunk in chunks:
            self.wfile.write(chunk)
        self.wfile.flush()


class UnixWsClient:
    """Minimal RFC 6455 client over the local `ragon app-server` Unix domain socket."""

    def __init__(self, path: Path) -> None:
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(30.0)
        self.sock.connect(str(path))
        handshake = (
            b"GET / HTTP/1.1\r\n"
            b"Host: localhost\r\n"
            b"Upgrade: websocket\r\n"
            b"Connection: Upgrade\r\n"
            b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
            b"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(handshake)
        self.buf = bytearray()
        while b"\r\n\r\n" not in self.buf:
            chunk = self.sock.recv(4096)
            assert chunk, "app-server closed before WebSocket upgrade"
            self.buf.extend(chunk)
        header, _, rest = bytes(self.buf).partition(b"\r\n\r\n")
        assert b" 101 " in header.splitlines()[0], header.decode(errors="replace")
        self.buf = bytearray(rest)

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self.sock.close()

    def _read_exact(self, count: int) -> bytes:
        while len(self.buf) < count:
            chunk = self.sock.recv(max(4096, count - len(self.buf)))
            assert chunk, "unexpected EOF on app-server Unix WebSocket"
            self.buf.extend(chunk)
        out = bytes(self.buf[:count])
        del self.buf[:count]
        return out

    def send_frame(self, payload: bytes, opcode: int = 0x1) -> None:
        mask = b"\x37\xfa\x21\x3d"
        header = bytearray([0x80 | opcode])
        size = len(payload)
        if size < 126:
            header.append(0x80 | size)
        elif size < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack(">H", size))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack(">Q", size))
        header.extend(mask)
        masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def send_json(self, message: dict[str, Any]) -> None:
        self.send_frame(json.dumps(message).encode())

    def recv_json(self) -> dict[str, Any]:
        fragments = bytearray()
        while True:
            first, second = self._read_exact(2)
            fin = bool(first & 0x80)
            opcode = first & 0x0F
            masked = bool(second & 0x80)
            length = second & 0x7F
            if length == 126:
                (length,) = struct.unpack(">H", self._read_exact(2))
            elif length == 127:
                (length,) = struct.unpack(">Q", self._read_exact(8))
            mask_key = self._read_exact(4) if masked else b""
            data = self._read_exact(length)
            if masked:
                data = bytes(byte ^ mask_key[index % 4] for index, byte in enumerate(data))
            if opcode == 0x9:
                self.send_frame(data, opcode=0xA)
                continue
            assert opcode != 0x8, "app-server closed WebSocket"
            fragments.extend(data)
            if fin:
                return json.loads(fragments.decode())

    def request(self, req_id: str, method: str, params: dict[str, Any]) -> dict[str, Any]:
        self.send_json({"id": req_id, "method": method, "params": params})
        while True:
            msg = self.recv_json()
            if msg.get("id") == req_id and "method" not in msg:
                assert "error" not in msg, f"{method} failed: {msg}"
                return msg["result"]


def _prepare_home(home: Path, store: AccountsStore, monkeypatch: pytest.MonkeyPatch) -> Path:
    codex_home = home / ".ragon"
    served = codex_home / "web"
    served.mkdir(parents=True)
    (codex_home / "config.toml").write_text("[features]\ndefault_mode_request_user_input = true\n")
    (served / "served-account.json").write_text(
        json.dumps({"user_id": store.user_by_name("alice")["user_id"], "username": "alice"})
    )
    installed = home / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
    installed.parent.mkdir(parents=True)
    installed.symlink_to(RAGON)
    monkeypatch.setattr(agents, "RAGON_BIN", RAGON)
    return codex_home


def _seed_session(home: Path, folder: Path, gate_url: str) -> str:
    folder.mkdir()
    seed = agents.AppServer(home, folder, gate_url)
    try:
        asks = {"cwd": str(folder), "approvalPolicy": "on-request", "sandbox": "read-only"}
        thread_id = str(seed.request("thread/start", asks)["thread"]["id"])
        assert seed.turn(thread_id)["status"] == "completed"
        return thread_id
    finally:
        seed.close()


def _start_web_server(
    home: Path, runtime: Path, accounts_url: str, accounts_port: int, gate_url: str
) -> tuple[subprocess.Popen[bytes], str]:
    web_port = _free_port()
    web_env = dict(
        os.environ,
        HOME=str(home),
        XDG_RUNTIME_DIR=str(runtime),
        RAGON_ACCOUNTS_URL=accounts_url,
        DREAMFERENCE_VLLM_HOST=gate_url,
    )
    web = subprocess.Popen(
        [
            RAGON,
            "web",
            "serve",
            "--port",
            str(web_port),
            "--accounts-port",
            str(accounts_port),
        ],
        env=web_env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    base = f"http://127.0.0.1:{web_port}"
    deadline = time.time() + 30
    while time.time() < deadline:
        try:
            urllib.request.urlopen(base + "/signin", timeout=2)
            break
        except urllib.error.HTTPError:
            break
        except OSError:
            time.sleep(0.2)
    return web, base


@contextlib.contextmanager
def primary_web_stack(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, Any]]:
    """Run real Accounts, real ModelGateService primary, stand-in Model, and real `ragon web`."""
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    model_server = ThreadingHTTPServer(("127.0.0.1", 0), Phone1141Model)
    model_server.told = {}  # type: ignore[attr-defined]
    threading.Thread(target=model_server.serve_forever, daemon=True).start()

    runtime = Path(tempfile.mkdtemp(prefix="phone1141-"))
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))

    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("alice", PASSWORD)
    store.create_user("bystander", PASSWORD)
    accounts_srv = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    threading.Thread(target=accounts_srv.serve_forever, daemon=True).start()
    accounts_port = accounts_srv.server_address[1]
    accounts_url = f"http://127.0.0.1:{accounts_port}"

    home = tmp_path / "home"
    codex_home = _prepare_home(home, store, monkeypatch)
    gate_state = tmp_path / "gate"
    with primary(accounts_url, gate_state, model_server) as (gate_port, environment):
        gate_url = f"http://127.0.0.1:{gate_port}"
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", gate_url)
        sign_in_node(home, gate_port)
        thread_id = _seed_session(home, tmp_path / "project", gate_url)
        web, base = _start_web_server(home, runtime, accounts_url, accounts_port, gate_url)
        try:
            yield {
                "base": base,
                "home": home,
                "codex_home": codex_home,
                "runtime": runtime,
                "signer": signer,
                "model": model_server,
                "gate_port": gate_port,
                "gate_state": gate_state,
                "environment": environment,
                "thread_id": thread_id,
            }
        finally:
            web.terminate()
            web.wait(timeout=20)
            accounts_srv.shutdown()
            model_server.shutdown()
            model_server.server_close()
            shutil.rmtree(runtime, ignore_errors=True)


def _find_app_server_socket(runtime: Path, codex_home: Path) -> Path:
    candidates = [
        runtime / "ragon" / "app-server.sock",
        codex_home / "web" / "run" / "app-server.sock",
    ]
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        for candidate in candidates:
            if candidate.exists():
                return candidate
        time.sleep(0.05)
    raise AssertionError(f"app-server socket not found under {candidates}")


def _answer_elsewhere_question(
    phone: Browser, runtime: Path, codex_home: Path, thread_id: str
) -> None:
    sock_path = _find_app_server_socket(runtime, codex_home)
    other = UnixWsClient(sock_path)
    try:
        other.request(
            "init-1",
            "initialize",
            {
                "clientInfo": {"name": "ragon-terminal-check", "title": None, "version": "1"},
                "capabilities": {"experimentalApi": True},
            },
        )
        other.send_json({"method": "initialized"})
        other.request("res-1", "thread/resume", {"threadId": thread_id})

        phone.say("ask-elsewhere")
        card = phone(
            "see",
            at="#approvals .card",
            text="This session waits for an answer that this page cannot give.",
        )
        assert "Answer it in the Ragon app or the terminal." in card
        assert phone("count", at="#approvals button") == 0

        question_id: Any = None
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            msg = other.recv_json()
            if msg.get("method") == "item/tool/requestUserInput" and "id" in msg:
                question_id = msg["id"]
                break
        assert question_id is not None, "did not observe item/tool/requestUserInput"

        other.send_json(
            {
                "id": question_id,
                "result": {"answers": {"choice_1": {"answers": ["Safe (Recommended)"]}}},
            }
        )
        phone("gone", at="#approvals .card", text="This session waits")
        assert phone("count", at="#approvals .card") == 0
        phone("see", at="#log", text="question-answered-1141")
    finally:
        other.close()


def _rewrite_recorded_tokens(
    auth_file: Path, signer: AccountsJwt, *, refresh_token: str | None = None
) -> str:
    doc = json.loads(auth_file.read_text())
    active = doc["active"]
    entry = doc["entries"][active]
    tokens = entry["tokens"]
    current = str(tokens["access_token"])
    claims = json.loads(AccountsJwt.b64url_decode(current.split(".")[1]))
    now = int(time.time())
    claims["iat"] = now - 7200
    claims["exp"] = now - 600
    expired = signer.sign(claims)
    assert signer.verify(expired) is None
    tokens["access_token"] = expired
    if "id_token" in tokens:
        tokens["id_token"] = expired
    if refresh_token is not None:
        tokens["refresh_token"] = refresh_token
    entry["last_refresh"] = "2020-01-01T00:00:00Z"
    auth_file.write_text(json.dumps(doc, indent=2) + "\n")
    return expired


def _gate_create_status(gate_port: int, bearer: str, environment: str) -> int:
    payload = json.dumps({"environment_id": environment, "prompt": "check"}).encode()
    req = urllib.request.Request(
        f"http://127.0.0.1:{gate_port}/backend-api/wham/tasks",
        data=payload,
        headers={"Authorization": f"Bearer {bearer}", "Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return resp.status
    except urllib.error.HTTPError as err:
        return err.code


def test_long_session_keeps_tail_and_elsewhere_question_clears_when_answered(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    with primary_web_stack(tmp_path, monkeypatch) as node:
        home: Path = node["home"]
        switch(home, "on")
        assert not (node["codex_home"] / "web" / "phone-internet").exists()

        with browser(node["base"]) as phone:
            phone("open")
            phone("go", to="/")
            assert phone("signIn", user="alice", password=PASSWORD) == 200
            phone.attach()
            assert "Connected by lan" in phone("text", at="#route")

            phone.say("long-part-1")
            phone("see", at="#log", text=":long-part-1-done")
            assert "HEAD-DROPPED-1141:" in phone("text", at="#log")

            phone.say("long-part-2")
            phone("see", at="#log", text=":long-part-2-done")

            phone.say("long-part-3")
            phone("see", at="#log", text=":long-part-3-done")

            phone.say("long-part-4")
            phone("see", at="#log", text=":TAIL-KEPT-1141")
            shown = phone("text", at="#log")
            assert ":TAIL-KEPT-1141" in shown
            assert "HEAD-DROPPED-1141:" not in shown
            assert 60000 < len(shown) <= 65536
            assert "Connected by lan" in phone("text", at="#route")

            _answer_elsewhere_question(
                phone, node["runtime"], node["codex_home"], node["thread_id"]
            )


def test_cloud_task_renews_expired_primary_sign_in_through_real_app_server(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    with primary_web_stack(tmp_path, monkeypatch) as node:
        home: Path = node["home"]
        codex_home: Path = node["codex_home"]
        gate_port: int = node["gate_port"]
        gate_state: Path = node["gate_state"]
        environment: str = node["environment"]
        signer: AccountsJwt = node["signer"]

        bad = subprocess.run(
            [RAGON, "web", "phone", "on", "--primary", "primary.example.org:8000"],
            env={**os.environ, "HOME": str(home)},
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert bad.returncode == 2
        assert not (codex_home / "web" / "phone-page").exists()
        assert not (codex_home / "web" / "phone-internet").exists()

        switch(home, "on", "--primary", f"127.0.0.1:{gate_port}")
        auth_file = codex_home / "auth.json"
        assert auth_file.is_file()

        expired = _rewrite_recorded_tokens(auth_file, signer)
        assert _gate_create_status(gate_port, expired, environment) == 401
        assert tasks(gate_state) == {}

        ran = tmp_path / "approved-1141.txt"
        with browser(node["base"]) as phone:
            phone("open")
            phone("go", to="/")
            assert phone("signIn", user="alice", password=PASSWORD) == 200

            phone.attach()
            phone.say(f"run ok1141: echo pass1141 >> {ran}")
            phone("see", at="#approvals .card", text="echo pass1141")
            phone("click", at="#approvals button", text="Approve")
            phone("see", at="#log", text="ended ok1141")
            assert phone("count", at="#approvals .card") == 0
            assert lines(ran) == ["pass1141"]

            phone("fill", at="#env", text=environment)
            phone("fill", at="#prompt", text="Read README.md without modifying files.")
            assert phone("post", at="#task", to="/api/phone/cloud-task") == 200
            started = phone("see", at="#taskout", text="Started: ")

            renewed_doc = json.loads(auth_file.read_text())
            renewed_token = renewed_doc["entries"][renewed_doc["active"]]["tokens"]["access_token"]
            assert renewed_token != expired
            verified = signer.verify(renewed_token)
            assert verified is not None and verified["exp"] > int(time.time())

            created = tasks(gate_state)
            assert len(created) == 1
            ((task_id, record),) = created.items()
            assert started == f"Started: {task_id}"
            assert record["user"] == "alice"

            _rewrite_recorded_tokens(auth_file, signer, refresh_token="revoked-refresh-token")
            assert phone("post", at="#task", to="/api/phone/cloud-task") == 503
            phone("see", at="#taskout", text="This node is not signed in for cloud tasks")
            assert len(tasks(gate_state)) == 1
