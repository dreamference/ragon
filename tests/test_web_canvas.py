"""The local canvas page: it serves its HTML and a status JSON, 404s the rest, binds loopback."""

import http.client
import json
import shutil
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference import web_canvas
from dreamference.web_canvas import CanvasHandler


def _get(path):
    server = web_canvas.http.server.ThreadingHTTPServer(("127.0.0.1", 0), CanvasHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        conn = http.client.HTTPConnection("127.0.0.1", server.server_address[1], timeout=5)
        conn.request("GET", path)
        response = conn.getresponse()
        return response.status, response.getheader("Content-Type"), response.read()
    finally:
        server.shutdown()
        server.server_close()


def test_the_index_is_the_canvas_page():
    for path in ("/", "/index.html"):
        status, kind, body = _get(path)
        assert status == 200 and kind.startswith("text/html")
        assert body.decode("utf-8") == web_canvas.CANVAS_HTML


def test_status_polling_does_not_depend_on_mermaid():
    node = shutil.which("node")
    if node is None:
        pytest.skip("Node is required to run the canvas script")
    status, _, body = _get("/")
    assert status == 200
    script = body.decode("utf-8").rsplit("<script>", 1)[1].split("</script>", 1)[0]
    fixture = """
globalThis.setInterval = (callback, delay) => console.log(callback.name, delay);
globalThis.fetch = async (url) => {
    console.log(url);
    return {json: async () => ({hardware: {}, vllm: {models: []}, context: {}})};
};
globalThis.document = {getElementById: () => ({style: {}})};
"""
    result = subprocess.run(
        [str(Path(node).resolve())],
        input=fixture + script,
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.splitlines() == ["fetchStatus 3000", "/api/status"]


def test_the_status_endpoint_reports_hardware_server_and_index(monkeypatch):
    class _Manager:
        def get_server_status(self):
            return {"healthy": True, "host": "h", "models": ["m"]}

    class _Context:
        def __init__(self, loaded):
            self.loaded = loaded

        def load_index(self):
            return self.loaded

        def get_summary(self):
            return {"total_indexed_files": 3}

    monkeypatch.setattr(web_canvas, "detect_gb10_hardware", lambda: {"gpu_name": "gb"})
    monkeypatch.setattr(web_canvas, "VLLMServerManager", _Manager)
    monkeypatch.setattr(web_canvas, "ContextEngine", lambda: _Context(True))
    status, kind, body = _get("/api/status")
    assert status == 200 and kind == "application/json"
    assert json.loads(body) == {
        "hardware": {"gpu_name": "gb"},
        "vllm": {"healthy": True, "host": "h", "models": ["m"]},
        "context": {"total_indexed_files": 3},
    }
    monkeypatch.setattr(web_canvas, "ContextEngine", lambda: _Context(False))
    assert json.loads(_get("/api/status")[2])["context"] == {"total_indexed_files": 0}


def test_any_other_path_is_a_404():
    assert _get("/nope")[0] == 404


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6636: the Canvas bind asks the reverse resolver",
)
def test_the_canvas_binds_without_reverse_dns():
    # A child gets the standard HTTPServer bind, without pytest's Mac-specific fixture.
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            """
import socket
from dreamference.web_canvas import _canvas_server

def getfqdn(_address):
    raise AssertionError("Canvas bind called the reverse resolver")

socket.getfqdn = getfqdn
with _canvas_server(0) as server:
    host, port = server.server_address
    assert host == server.server_name == "127.0.0.1"
    assert port == server.server_port > 0
""",
        ],
        capture_output=True,
        text=True,
        timeout=10,
    )
    assert result.returncode == 0, result.stderr


def test_the_server_binds_loopback_and_runs_in_a_thread(monkeypatch, capsys):
    bound = []

    class _Server:
        def __init__(self, address, handler):
            bound.append((address, handler))

        def serve_forever(self):
            bound.append("served")

    monkeypatch.setattr(web_canvas.http.server, "ThreadingHTTPServer", _Server)
    thread = web_canvas.start_web_canvas_server(port=8123)
    thread.join(timeout=5)
    assert bound[0] == (("127.0.0.1", 8123), CanvasHandler) and bound[1] == "served"
    assert "http://localhost:8123" in capsys.readouterr().out


def _wait_for_canvas(process, port):
    deadline = time.monotonic() + 10
    while True:
        try:
            socket.create_connection(("127.0.0.1", port), timeout=1).close()
            return
        except ConnectionRefusedError:
            if process.poll() is not None:
                pytest.fail(f"Canvas exited during startup: {process.communicate()[0]}")
            if time.monotonic() >= deadline:
                pytest.fail("Canvas did not start")
            time.sleep(0.05)


@pytest.fixture
def canvas_command(tmp_path):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    command = """
import _thread
import sys
import threading
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

def interrupt():
    if sys.stdin.readline():
        _thread.interrupt_main()

threading.Thread(target=interrupt, daemon=True).start()
DreamferenceCLIController.run_cli(sys.argv[1:])
"""
    with subprocess.Popen(
        [
            sys.executable,
            "-c",
            command,
            "--config",
            str(tmp_path / "ragon.toml"),
            "web",
            "--port",
            str(port),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    ) as process:
        try:
            _wait_for_canvas(process, port)
            yield process, port
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate()


def test_the_web_command_ends_on_interrupt(canvas_command):
    process, _ = canvas_command
    output, _ = process.communicate(input="interrupt\n", timeout=4)
    assert process.returncode == 0, output
    assert "Stopping Web Canvas UI" in output


def test_the_web_command_answers_while_a_connection_is_idle(canvas_command):
    _, port = canvas_command
    with socket.create_connection(("127.0.0.1", port), timeout=1) as idle:
        idle.sendall(b"GET / HTTP/1.1\r\n")
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
        try:
            connection.request("GET", "/")
            assert connection.getresponse().status == 200
        finally:
            connection.close()
