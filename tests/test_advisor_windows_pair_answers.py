"""Both node programs answer the Advisor's requests alike.

The Python one here, the native Windows one in ragon-rs/supervisor/tests/advisor_answers.rs.
"""

import http.server
import json
import os
import socket
import sys
import threading
from pathlib import Path

import pytest

from dreamference.advisor import process_engine
from dreamference.advisor.link_authorization import STATE_REL
from dreamference.advisor.stage_layout import MAC_CHAIN
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState
from dreamference.node.node_advisor_serve import NodeAdvisorServe
from dreamference.node.node_pairing import KEY_NAME
from dreamference.node.node_serve import NodeServe

VECTORS = json.loads(
    (Path(__file__).parents[1] / "ragon-rs/vectors/advisor/node-requests.json").read_text("utf-8")
)


@pytest.mark.parametrize("case", VECTORS["cases"], ids=lambda case: case["name"])
def test_the_python_node_answers_as_the_shared_file_says(case, tmp_path, monkeypatch, capsysbinary):
    monkeypatch.setenv("HOME", str(tmp_path))
    if not case.get("no_key"):
        (tmp_path / ".ssh").mkdir()
        (tmp_path / f".ssh/{KEY_NAME}.pub").write_text(f"{VECTORS['key']} a comment\n")
    operation, *arguments = case["request"]
    assert NodeAdvisorServe.serve(operation, arguments, "0123456789abcdef") == case["exit"]
    out, err = capsysbinary.readouterr()
    assert out == (bytes(case["zeros"]) if "zeros" in case else case.get("stdout", "").encode())
    assert err.decode() == case.get("stderr", "")


def test_the_record_line_is_the_one_that_the_other_half_reads():
    record = StageRecord(**VECTORS["record"])
    assert record.to_json() == VECTORS["record_line"]
    assert StageRecord.from_json(VECTORS["record_line"].encode()) == record


CHAIN = VECTORS["chain"]


@pytest.fixture
def front():
    """The model list of stage 0's front, on a port of its own; `state` is what it says."""

    class Models(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            body = json.dumps({"data": [{"id": "m", "state": self.server.state}]}).encode()
            self.send_response(200 if self.path == "/v1/models" else 404)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *said) -> None:
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Models) as server:
        server.state = "loading"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        yield server
        server.shutdown()


def _set_up(home: Path, case: dict, pid: str) -> None:
    """This machine as a setup leaves it: the record, the keys, the model, the program, the process."""
    root, stage, broken = home / STATE_REL, case["stage"], case.get("broken")
    machines = [
        {"name": f"mini-{each}", "node": f"node-{each}", "key": "" if each == stage else key}
        for each, key in enumerate(CHAIN["keys"][:3])
    ]
    AdvisorState(
        installed=True, half=stage, files={"w.safetensors": 3}, build=CHAIN["build"],
        manifest=CHAIN["manifest"], split=CHAIN["split"], machines=machines,
    ).write(root)  # fmt: skip
    (root / "model").mkdir()
    (root / "model/w.safetensors").write_bytes(b"w" if broken == "model" else b"www")
    (root / "engine.pid").write_text(f"{pid} earlier" if broken == "pid" else pid)
    program = home / "installed/bin" / MAC_CHAIN.program
    program.parent.mkdir(parents=True)
    if broken != "missing":
        program.write_text("another" if broken == "program" else CHAIN["program"])
        program.chmod({"mode": 0o644, "others": 0o641}.get(broken, 0o755))


@pytest.mark.skipif(sys.platform == "win32", reason="a Windows node is no stage of three")
@pytest.mark.parametrize("case", CHAIN["cases"], ids=lambda case: case["name"])
def test_the_python_node_answers_for_three_stages(case, front, tmp_path, monkeypatch, capsysbinary):
    """The process that is asked about is this one: it holds the port, and its start is the real one."""
    if case.get("broken") == "others" and os.getuid() == 0:
        pytest.skip("root may start a file that any account may execute")
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("RAGON_INSTALL_DIR", str(tmp_path / "installed"))
    monkeypatch.setenv("PATH", f"{tmp_path / 'installed/bin'}{os.pathsep}{os.environ['PATH']}")
    (tmp_path / ".ssh").mkdir()
    (tmp_path / f".ssh/{KEY_NAME}.pub").write_text(f"{VECTORS['key']} a comment\n")
    front.state = case.get("front", "loading")
    with socket.socket() as free:  # no listener: the port of a stage that is down
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1] if case.get("broken") == "down" else front.server_address[1]
        monkeypatch.setattr(process_engine, "LINK_PORT", port)
        monkeypatch.setattr(process_engine, "DEFAULT_PORT", port)
        if case["stage"] is not None:
            started = process_engine.ProcessAdvisorEngine._start_identity(os.getpid())
            _set_up(tmp_path, case, f"{os.getpid()} {started}")
        operation, *arguments = case["request"]
        tag = NodeServe.key_tag(CHAIN["keys"][case["asker"]])
        assert NodeAdvisorServe.serve(operation, arguments, tag) == 0
    out, err = capsysbinary.readouterr()
    assert (out.decode(), err) == (case["stdout"], b"")
