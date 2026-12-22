"""Exercise fleet dispatch against a member's loopback HTTPS endpoint."""

import json
import os
import ssl
import subprocess
import sys
from collections.abc import Iterator
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread
from typing import Final

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.service_key import set_windows_acl
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls

PRIMARY: Final = "11111111-1111-4111-8111-111111111111"
MEMBER: Final = "22222222-2222-4222-8222-222222222222"
TEST_KEY: Final = "fixture-only"
PAUSE_MARKER: Final = Path(".config/dreamference/index-paused")


@pytest.fixture
def member_rest(tmp_path: Path) -> Iterator[tuple[str, str, Path]]:
    """Serve the resume endpoint over TLS and run the real handler in the member home."""
    member_home = tmp_path / "member"
    marker = member_home / PAUSE_MARKER
    marker.parent.mkdir(parents=True)
    marker.touch()
    tls = ModelGateTls.ensure(member_home / "tls", ["localhost"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls / SERVER_CERT, tls / SERVER_KEY)
    member_env = {**os.environ, "HOME": str(member_home), "USERPROFILE": str(member_home)}
    member_env["CODEX_HOME"] = str(member_home / ".ragon")

    class MemberHandler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            if self.path != f"/api/admin/v1/nodes/{MEMBER}/index:resume":
                self.send_error(HTTPStatus.NOT_FOUND)
                return
            if self.headers.get("Authorization") != f"Bearer {TEST_KEY}":
                self.send_error(HTTPStatus.UNAUTHORIZED)
                return
            length = int(self.headers.get("Content-Length", "0"))
            request = {"action": "index.resume", "inputs": json.loads(self.rfile.read(length))}
            outcome = subprocess.run(
                [
                    sys.executable,
                    "-c",
                    "import json, sys; from dreamference.admin.runner import AdminRunner; "
                    "print(json.dumps(AdminRunner.run(json.load(sys.stdin), "
                    "platform='linux', airgapped=False)))",
                ],
                input=json.dumps(request),
                capture_output=True,
                text=True,
                env=member_env,
                timeout=15,
                check=True,
            )
            result = json.loads(outcome.stdout)
            self.send_response(HTTPStatus.OK if result["ok"] else HTTPStatus.BAD_REQUEST)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(outcome.stdout.encode())

    with HTTPServer(("localhost", 0), MemberHandler) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"https://localhost:{server.server_port}", (tls / CA_CERT).read_text(), marker
        finally:
            server.shutdown()
            thread.join()


@pytest.mark.parametrize(
    ("has_key", "summary"),
    [
        pytest.param(True, "1 of 1 nodes done.", id="member-changed"),
        pytest.param(False, "0 of 1 nodes done, 1 failed.", id="missing-key"),
    ],
)
def test_fleet_resume_reports_member_outcome(
    member_rest: tuple[str, str, Path], has_key: bool, summary: str
) -> None:
    url, ca, member_marker = member_rest
    identity = NodeIdentity.path()
    identity.parent.mkdir(parents=True, exist_ok=True)
    identity.write_text(PRIMARY)
    record = NodePairing.record_path(MEMBER)
    record.parent.mkdir(parents=True, exist_ok=True)
    record.write_text(json.dumps({"node": MEMBER, "name": "member"}))
    if has_key:
        credential = NodeApiRoute.key_path(MEMBER)
        credential.write_text(json.dumps({"node": MEMBER, "url": url, "ca": ca, "key": TEST_KEY}))
        credential.chmod(0o600)
        set_windows_acl(credential)

    primary_marker = Path.home() / PAUSE_MARKER
    primary_marker.parent.mkdir(parents=True, exist_ok=True)
    primary_marker.touch()
    assert member_marker.is_file()

    result = AdminRunner.run(
        {
            "action": "fleet.run",
            "inputs": {"action": "index.resume", "inputs": {}, "nodes": [MEMBER]},
        },
        platform="linux",
        airgapped=False,
    )

    assert primary_marker.is_file()
    assert member_marker.is_file() is (not has_key)
    assert result["ok"] is has_key
    assert result["summary"] == summary
    if has_key:
        assert result["fields"]["items"] == [
            {"id": MEMBER, "node": MEMBER, "ok": True, "summary": "Indexing resumed."},
        ]
