"""The pictures fixture hands out its login only for a web server it started itself."""

from __future__ import annotations

import importlib.util
import sys
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in ragon is a script")

# Stands in for `ragon web serve --port N`, in the order of the real one: it starts slowly, ends
# with status 1 when the port is taken, and writes `web/server.json` only after it has bound.
STAND_IN: Final = """
import json, os, socket, sys, time
from pathlib import Path

port = int(sys.argv[sys.argv.index("--port") + 1])
time.sleep(1)
listener = socket.socket()
listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
try:
    listener.bind(("127.0.0.1", port))
    listener.listen()
except OSError:
    sys.exit(1)
record = {"pid": os.getpid(), "port": port}
(Path(os.environ["CODEX_HOME"]) / "web" / "server.json").write_text(json.dumps(record))
listener.settimeout(20)
connection, _ = listener.accept()
connection.recv(4096)
connection.sendall(b"HTTP/1.1 200 OK\\r\\nContent-Length: 0\\r\\nConnection: close\\r\\n\\r\\n")
connection.close()
published = Path(os.environ["HOME"]).parent / "url"
deadline = time.monotonic() + 10
while not published.exists():
    if time.monotonic() > deadline:
        sys.exit(3)
    time.sleep(0.05)
"""


@pytest.fixture
def fixture_script() -> ModuleType:
    """`scripts/docs_pictures_node.py`, loaded as a module."""
    spec = importlib.util.spec_from_file_location(
        "docs_pictures_node", REPO / "scripts" / "docs_pictures_node.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@contextmanager
def listener(status: int) -> Iterator[int]:
    """Somebody else's server on a loopback port, answering every request with `status`."""

    class Answer(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.send_response(status)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def log_message(self, format: str, *args: object) -> None:
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Answer) as server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server.server_address[1]
        finally:
            server.shutdown()
            worker.join()


def run(module: ModuleType, tmp_path: Path, port: int, monkeypatch: pytest.MonkeyPatch) -> int:
    """The fixture's `main` on `port`, with the stand-in as the built `ragon`."""
    ragon = tmp_path / "ragon"
    ragon.write_text(f"#!{sys.executable}\n{STAND_IN}")
    ragon.chmod(0o755)
    monkeypatch.setattr(module, "PORT", port)
    monkeypatch.setattr(module, "WAIT_SECONDS", 20)
    argv = ["docs_pictures_node.py", "--ragon", str(ragon), "--dir", str(tmp_path / "web")]
    monkeypatch.setattr(sys, "argv", argv)
    return module.main()


@pytest.mark.parametrize("status", [200, 404])
def test_a_taken_port_gets_no_login(
    fixture_script: ModuleType, tmp_path: Path, status: int, monkeypatch: pytest.MonkeyPatch
) -> None:
    with listener(status) as port:
        code = run(fixture_script, tmp_path, port, monkeypatch)
    published = [n for n in ("url", "user", "password") if (tmp_path / "web" / n).exists()]
    assert published == []
    assert code == 1


def test_its_own_server_gets_the_login(
    fixture_script: ModuleType, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    with listener(200) as port:
        pass  # a port that was free a moment ago
    assert run(fixture_script, tmp_path, port, monkeypatch) == 0
    assert (tmp_path / "web" / "url").read_text() == f"http://127.0.0.1:{port}/\n"
    assert (tmp_path / "web" / "password").read_text().strip()
