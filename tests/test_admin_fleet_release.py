"""`fleet.run` from an installed wheel, with no source tree, against a member's HTTPS listener."""

import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import zipfile
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread
from typing import Any, Final

import pytest

from dreamference.admin.catalogue import load_catalogue
from dreamference.admin.fleet_routes import FleetRoutes
from dreamference.admin.runner import AdminRunner
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.service_key import set_windows_acl
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls

ROOT: Final = Path(__file__).resolve().parents[1]
PRIMARY: Final = "11111111-1111-4111-8111-111111111111"
MEMBER: Final = "22222222-2222-4222-8222-222222222222"
TEST_KEY: Final = "fixture-only"
RESUME_PATH: Final = f"/api/admin/v1/nodes/{MEMBER}/index:resume"
CHILD: Final = """
import json, sys
import dreamference
from dreamference.admin.runner import AdminRunner
answer = AdminRunner.run(json.load(sys.stdin), platform="linux", airgapped=False)
print(json.dumps({"package": dreamference.__path__[0], "answer": answer}))
"""


@pytest.fixture(scope="module")
def installed(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """The wheel's files alone, built from a copy that holds only what setup.py packages."""
    base = tmp_path_factory.mktemp("release")
    source = base / "source"
    source.mkdir()
    for name in ("setup.py", "pyproject.toml", "README.md"):
        shutil.copy2(ROOT / name, source / name)
    shutil.copytree(
        ROOT / "dreamference", source / "dreamference", ignore=shutil.ignore_patterns("__pycache__")
    )
    pip = [sys.executable, "-m", "pip", "wheel", "--no-deps", "--no-build-isolation", "-q"]
    built = subprocess.run(
        [*pip, "--disable-pip-version-check", "-w", str(base), str(source)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert built.returncode == 0, built.stderr[-2000:]
    shutil.rmtree(source)
    site = base / "site"
    with zipfile.ZipFile(next(base.glob("*.whl"))) as wheel:
        wheel.extractall(site)
    return site


@pytest.fixture
def member(tmp_path: Path) -> Iterator[dict[str, Any]]:
    """A paired member with a valid key; it answers 200 and records each request.

    With `json_only` in its reply it takes a body only as the Admin API does (`rest.rs`).
    """
    tls = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls / SERVER_CERT, tls / SERVER_KEY)
    seen: list[tuple[str, str | None]] = []
    reply = {"status": 200, "body": b'{"ok": true, "summary": "Indexing resumed."}'}

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            self.rfile.read(int(self.headers.get("Content-Length", "0")))
            seen.append((self.path, self.headers.get("Authorization")))
            kind = self.headers.get("Content-Type", "").split(";")[0].strip().lower()
            refused = reply.get("json_only") and kind != "application/json"
            self.send_response(415 if refused else int(reply["status"]))
            self.end_headers()
            self.wfile.write(reply["body"])

    identity = NodeIdentity.path()
    identity.parent.mkdir(parents=True, exist_ok=True)
    identity.write_text(PRIMARY)
    record = NodePairing.record_path(MEMBER)
    record.parent.mkdir(parents=True, exist_ok=True)
    record.write_text(json.dumps({"node": MEMBER, "name": "member"}))
    with HTTPServer(("localhost", 0), Handler) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        _hold_key(f"https://localhost:{server.server_port}", (tls / CA_CERT).read_text())
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield {"seen": seen, "reply": reply, "ca": (tls / CA_CERT).read_text()}
        finally:
            server.shutdown()
            thread.join()


def _hold_key(url: str, ca: str) -> None:
    held = NodeApiRoute.key_path(MEMBER)
    held.write_text(json.dumps({"node": MEMBER, "url": url, "ca": ca, "key": TEST_KEY}))
    held.chmod(0o600)
    set_windows_acl(held)


def _resume(site: Path, cwd: Path) -> dict[str, Any]:
    """Runs `fleet.run` with `index.resume` for the member, in the installed package."""
    inputs = {"action": "index.resume", "inputs": {}, "nodes": [MEMBER]}
    done = subprocess.run(
        [sys.executable, "-c", CHILD],
        input=json.dumps({"action": "fleet.run", "inputs": inputs}),
        env={**os.environ, "PYTHONPATH": str(site)},
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert done.returncode == 0, done.stderr[-2000:]
    said = json.loads(done.stdout.splitlines()[-1])
    assert Path(said["package"]).resolve() == (site / "dreamference").resolve()
    answer: dict[str, Any] = said["answer"]
    return answer


def test_an_installed_wheel_reaches_the_member(
    installed: Path, member: dict[str, Any], tmp_path: Path
) -> None:
    answer = _resume(installed, tmp_path)

    assert member["seen"] == [(RESUME_PATH, f"Bearer {TEST_KEY}")]
    assert (answer["ok"], answer["summary"]) == (True, "1 of 1 nodes done.")
    assert answer["fields"]["items"][0]["summary"] == "Indexing resumed."


def test_a_member_with_a_closed_port_is_reported_as_unreachable(
    installed: Path, member: dict[str, Any], tmp_path: Path
) -> None:
    with socket.socket() as closed:
        closed.bind(("127.0.0.1", 0))  # held but not listening: a connection is refused
        _hold_key(f"https://127.0.0.1:{closed.getsockname()[1]}", member["ca"])
        answer = _resume(installed, tmp_path)

    assert member["seen"] == []
    assert (answer["ok"], answer["summary"]) == (False, "0 of 1 nodes done, 1 failed.")
    assert answer["log"] == [f"{MEMBER}: failed: The node is not reachable."]


@pytest.mark.xfail(
    strict=True,
    raises=subprocess.TimeoutExpired,
    reason="bug #6813: the helper gives up as soon as the product's own wait for a member ends",
)
def test_a_member_that_drops_the_connection_is_reported_as_unreachable(
    installed: Path, member: dict[str, Any], tmp_path: Path
) -> None:
    # A listener that accepts nothing and whose queue is full answers a new connection with
    # silence (Linux), as a host that drops connections does.
    with socket.socket() as silent:
        silent.bind(("127.0.0.1", 0))
        silent.listen(0)
        with socket.create_connection(silent.getsockname()):
            _hold_key(f"https://127.0.0.1:{silent.getsockname()[1]}", member["ca"])
            answer = _resume(installed, tmp_path)

    assert member["seen"] == []
    assert answer["log"] == [f"{MEMBER}: failed: The node is not reachable."]


@pytest.mark.parametrize(
    ("status", "body", "summary"),
    [
        pytest.param(409, b"not json", "HTTP 409", id="refused"),
        pytest.param(200, b"not json", "The node's answer is not readable.", id="unreadable"),
    ],
)
def test_a_member_that_answers_badly_is_reported_as_failed(
    installed: Path, member: dict[str, Any], tmp_path: Path, status: int, body: bytes, summary: str
) -> None:
    member["reply"].update(status=status, body=body)

    answer = _resume(installed, tmp_path)

    assert len(member["seen"]) == 1
    assert answer["ok"] is False
    assert answer["log"] == [f"{MEMBER}: failed: {summary}"]


@pytest.mark.parametrize(
    ("action", "inputs"),
    [
        ("fleet.run", {"action": "index.resume", "inputs": {}, "nodes": [MEMBER]}),
        ("update.roll", {"nodes": [MEMBER]}),
    ],
)
def test_a_member_that_takes_only_json_runs_the_remote_step(
    member: dict[str, Any], action: str, inputs: dict[str, Any]
) -> None:
    member["reply"]["json_only"] = True

    answer = AdminRunner.run(
        {"action": action, "inputs": inputs}, platform="linux", airgapped=False
    )

    assert len(member["seen"]) == 1
    assert answer["ok"] is True, answer


def test_every_fleet_action_has_a_member_route() -> None:
    actions = load_catalogue()["actions"]
    fleet = [name for name, action in actions.items() if action.get("fleet")]

    assert fleet
    assert [name for name in fleet if FleetRoutes.find(name, MEMBER) is None] == []
    assert FleetRoutes.find("server.stop", MEMBER) is None
