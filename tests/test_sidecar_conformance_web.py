"""The web UI and the forge's SSH port in the shared conformance set (NODE_SIDECARS SC11, C1).

The web cases (`cases.json`, `web`) are what `ragon web` answers a signed-out client on a Linux
node: every route asks for a sign-in (the routes to the sidecars included) and a request from
another origin is refused first. They run against a stand-in here and, with
`RAGON_SIDECAR_WEB_URL=http://127.0.0.1:<port>` (the node's web port, forwarded to loopback when
the node is another machine), against a real node: Linux, Windows or macOS.

The forge's SSH port (2222) is a banner check: Forgejo's own SSH server answers `SSH-2.0-...`.
`RAGON_SIDECAR_FORGE_SSH=<port>` points it at a live node (default 2222).
"""

import os
import socket
import threading
from http.server import HTTPServer

import pytest
import sidecar_conformance as sc

DATA = sc.load()
WEB = DATA["web"]
URL = os.environ.get(WEB["env"], "")
SSH = DATA["ssh"]["forge"]


@pytest.fixture(scope="module")
def stand_in_web():
    server = HTTPServer((sc.LOOPBACK, 0), sc._Handler)
    server.kind = "web"
    threading.Thread(target=server.serve_forever, args=(0.03,), daemon=True).start()
    yield f"http://{sc.LOOPBACK}:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


@pytest.fixture(params=["stand-in"] + (["live"] if URL else []))
def web_base(request, stand_in_web):
    return stand_in_web if request.param == "stand-in" else URL.rstrip("/")


@pytest.mark.parametrize("case", WEB["cases"], ids=[c["name"] for c in WEB["cases"]])
def test_web_signed_out_gets_the_recorded_answer(web_base, case):
    status, body, got = sc.request_full(web_base, case)
    assert sc.case_errors(case, status, body, got) == []


def test_every_web_route_to_a_sidecar_is_covered_signed_out():
    paths = {c["path"] for c in WEB["cases"]}
    assert {"/forge/", "/api/images/x", "/api/transcribe", "/api/search"} <= paths
    assert {c["status"] for c in WEB["cases"]} == {401, 403}


def test_the_rust_router_test_replays_the_same_cases():
    """The real-router test (ragon-rs/web/tests/server.rs) reads this copy of the recorded cases."""
    import json
    from pathlib import Path

    copy = Path(__file__).parent.parent / "ragon-rs/web/vectors/signed-out-web.json"
    assert json.loads(copy.read_text()) == WEB


def test_the_web_port_is_the_linux_one():
    assert WEB["port"] == 3100


def test_a_changed_answer_is_caught():
    case = WEB["cases"][1]
    assert sc.case_errors(case, 200, "Hello", {}) == [
        "status 200, expected 401",
        f"text 'Hello', expected {case['text']!r}",
    ]
    page = WEB["cases"][0]
    errors = sc.case_errors(page, 401, "<html>", {"content-type": "text/html"})
    assert any("x-frame-options" in e for e in errors)
    assert any("data-unpaired" in e for e in errors)


def test_the_forge_version_is_the_pinned_one():
    from dreamference.forge.forge_settings import FORGE_IMAGE

    forge = {c["name"]: c for c in DATA["sidecars"]["forge"]["cases"]}
    version = forge["same version as the other nodes"]["equals_at"]["info.version"]
    assert version.split("+")[0] in FORGE_IMAGE


@pytest.fixture
def ssh_stand_in():
    server = socket.socket()
    server.bind((sc.LOOPBACK, 0))
    server.listen(1)

    def serve():
        conn, _ = server.accept()
        conn.sendall(b"SSH-2.0-Go\r\n")
        conn.close()

    threading.Thread(target=serve, daemon=True).start()
    yield server.getsockname()[1]
    server.close()


def _banner(port):
    with socket.create_connection((sc.LOOPBACK, port), timeout=5) as conn:
        return conn.recv(64).decode("ascii", "replace")


def test_forge_ssh_answers_a_banner_on_a_stand_in(ssh_stand_in):
    assert _banner(ssh_stand_in).startswith(SSH["banner_prefix"])


@pytest.mark.skipif(not os.environ.get("RAGON_SIDECAR_FORGE_SSH"), reason="live node only")
def test_forge_ssh_answers_a_banner_on_a_live_node():
    assert _banner(int(os.environ["RAGON_SIDECAR_FORGE_SSH"])).startswith(SSH["banner_prefix"])
