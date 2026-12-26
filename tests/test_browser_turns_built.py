"""A phone chat's turns in the built `ragon`: the browser server and the turn's socket.

A thread the phone bridge names (`ragon_phone_browser`) gets Ragon's browser server, and every turn
of it opens a socket under `CODEX_HOME/browser/turns/` which is gone when the turn ends, completed
or interrupted (ragon-rs/src/browser_turns.rs). The model server is a stand-in that holds its answer
until the test has looked.
"""

import json
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
from contextlib import suppress
from pathlib import Path
from queue import Queue

import pytest

from tests.test_advisor_stream_real_app_server import base, serve  # noqa: F401
from tests.test_automation_run_one_real_app_server import StandIn
from tests.test_heartbeat_real_app_server import RAGON, AppServer

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="needs a ragon built on this machine"),
]

WAIT_S = 30


class SharedServer(AppServer):
    """The app-server as `ragon web` runs it for phones: a websocket on a socket file, no stdin."""

    def __init__(self, ragon: Path, work: Path, env: dict[str, str]) -> None:
        path = work.parent / "app.sock"
        self.proc = subprocess.Popen(
            [ragon, "app-server", "--listen", f"unix://{path}"],
            cwd=work,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.sock = socket.socket(socket.AF_UNIX)
        end = time.monotonic() + 60
        while self.sock.connect_ex(str(path)):
            assert time.monotonic() < end and self.proc.poll() is None, "no app-server socket"
            time.sleep(0.05)
        self.sock.sendall(
            b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.stream = self.sock.makefile("rb")
        assert b" 101 " in self.stream.readline(), "no websocket"
        while self.stream.readline() not in (b"\r\n", b""):
            pass
        self.lines: Queue[dict] = Queue()
        self.next_id = 0
        threading.Thread(target=self._read, daemon=True).start()

    def __exit__(self, *_exc: object) -> None:
        self.sock.close()
        self.proc.kill()
        self.proc.wait(timeout=10)

    def _read(self) -> None:
        with suppress(OSError, ValueError, struct.error):
            while head := self.stream.read(2):
                size = head[1] & 0x7F
                if size >= 126:
                    extra = 2 if size == 126 else 8
                    size = int.from_bytes(self.stream.read(extra), "big")
                data = self.stream.read(size)
                if head[0] & 0x0F == 1:
                    self.lines.put(json.loads(data))

    def _send(self, message: dict) -> None:
        data = json.dumps(message).encode()
        size = len(data)
        head = (
            bytes([0x81, 0x80 | size])
            if size < 126
            else bytes([0x81, 0xFE]) + struct.pack(">H", size)
        )
        # A client's frames are masked; a mask of zeros leaves the bytes as they are.
        self.sock.sendall(head + bytes(4) + data)


class Held(StandIn):
    """Answers each request only once the test sets `release`."""

    def do_POST(self) -> None:  # noqa: N802
        self.server.asked.set()  # type: ignore[attr-defined]
        if self.server.release.wait(WAIT_S):  # type: ignore[attr-defined]
            super().do_POST()


def sockets(home: Path) -> list[Path]:
    return [p for p in (home / "browser" / "turns").glob("*") if stat.S_ISSOCK(p.stat().st_mode)]


def gone(home: Path) -> bool:
    end = time.monotonic() + 10
    while sockets(home) and time.monotonic() < end:
        time.sleep(0.05)
    return not sockets(home)


@pytest.mark.parametrize("ending", ["completed", "interrupted"])
def test_a_phone_chat_gets_the_browser_and_its_turn_socket_lives_as_long_as_the_turn(
    base: Path,  # noqa: F811
    ending: str,
) -> None:
    model = serve(Held, asked=threading.Event(), release=threading.Event())
    home, work = base / "home", base / "work"
    home.mkdir()
    work.mkdir()
    (home / "config.toml").write_text("[features]\nremote_browser_approvals = true\n")
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(base / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }

    def ended(message: dict) -> bool:
        return message.get("method") == "turn/completed"

    try:
        with SharedServer(RAGON, work, env) as server:

            def servers(thread: str) -> str:
                return json.dumps(server.request("mcpServerStatus/list", {"threadId": thread}))

            plain = server.request("thread/start", {"cwd": str(work)})["thread"]["id"]
            assert '"ragon_browser"' not in servers(plain), servers(plain)
            phone_config = {"cwd": str(work), "config": {"ragon_phone_browser": True}}
            thread = server.request("thread/start", phone_config)["thread"]["id"]
            assert '"ragon_browser"' in servers(thread), servers(thread)
            assert not sockets(home), "a socket before any turn"
            text = [{"type": "text", "text": "Look it up."}]
            model.asked.clear()  # what a thread's start asked is not the turn
            turn = server.request("turn/start", {"threadId": thread, "input": text})["turn"]["id"]
            server.until("the turn's start", lambda m: m.get("method") == "turn/started")
            assert model.asked.wait(WAIT_S), "the turn never reached the model"
            assert len(sockets(home)) == 1, sockets(home)
            if ending == "interrupted":
                server.request("turn/interrupt", {"threadId": thread, "turnId": turn})
            else:
                model.release.set()
            done = server.until("the end of the turn", ended)
            assert done["params"]["turn"]["status"] == ending, done
            assert gone(home), f"the socket outlived the {ending} turn: {sockets(home)}"
    finally:
        model.release.set()
        model.shutdown()
