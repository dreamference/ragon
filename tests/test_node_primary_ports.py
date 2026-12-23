"""A paired node without Python: its primary over the link port, every other machine refused.

FRONTDOOR R35, R36, R58, R59, on macOS and Windows (ragon-rs/remote-node/src/node_doors.rs). The
primary is the real one: its certificates, its report reader and its forwarding connection. Runs
with RAGON_CLUSTER_NODE only (see test_cluster_certificates.py), where 127.0.0.2 stands for another
machine. The crate's own tests cover the same rules without Python.
"""

import asyncio
import http.server
import json
import socket
import threading
from typing import ClassVar

import pytest

from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.node.group_endpoint.node_link import NodeLink
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    RUST_NODE,
    authority,
    nodes,
    primary,
)
from tests.test_cluster_certificates import pytestmark as needs_openssl
from tests.test_node_report import Rig

pytestmark = [
    needs_openssl,
    pytest.mark.skipif(not RUST_NODE, reason="needs RAGON_CLUSTER_NODE"),
]
ANOTHER_MACHINE = "127.0.0.2"
MODELS = b"GET /v1/models HTTP/1.1\r\nHost: n\r\nConnection: close\r\n\r\n"


def pytest_generate_tests(metafunc):
    if "nodes" in metafunc.fixturenames:
        kinds = [(RUST_NODE,), (RUST_NODE, True)]
        metafunc.parametrize("nodes", kinds, ids=["rust", "rust-service"], indirect=True)


class StreamingEngine(http.server.BaseHTTPRequestHandler):
    """Lists one model, and streams what it was asked in two pieces."""

    asked: ClassVar[list] = []

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data": [{"id": "org/m"}]}' if self.path == "/v1/models" else b"")

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.asked.append((self.path, json.loads(body)))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for piece in (b"data: one\n\n", b"data: [DONE]\n\n"):
            self.wfile.write(piece)
            self.wfile.flush()

    def log_message(self, *_):
        pass


@pytest.fixture
def rig(nodes, tmp_path):  # noqa: F811 - the fixture above
    made = Rig(nodes[NODE], tmp_path)
    made.pair()
    yield made
    made.close()


def _forward(link_port, path, body):
    """Sends a request as the front door does; the status and the whole answer."""

    async def run():
        node = ForwardNode(NODE, "127.0.0.1", link_port, None)
        link = NodeLink(node, ClusterTls.primary_client_context(), 20)
        await link.open(5)
        await link.send(ForwardRequest.build(path, (), json.dumps(body).encode(), None, None))
        status, _ = await link.head()
        whole = b"".join([piece async for piece in link.body()])
        link.drop()
        return status, whole

    return asyncio.run(run())


def _plain(port, request, source="127.0.0.1"):
    with socket.create_connection(("127.0.0.1", port), 20, (source, 0)) as link:
        link.sendall(request)
        return b"".join(iter(lambda: link.recv(65536), b""))


def test_the_primary_runs_a_request_over_the_link(rig):
    rig.engine.stop()
    engine = http.server.ThreadingHTTPServer(("127.0.0.1", rig.engine.port), StreamingEngine)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    rig.engine.server = engine
    StreamingEngine.asked.clear()
    body = {"model": "the-primarys-name", "input": "é", "stream": True}
    answer = _forward(rig.link, "/v1/responses", body)
    assert answer == (200, b"data: one\n\ndata: [DONE]\n\n")
    assert StreamingEngine.asked == [("/v1/responses", {**body, "model": "org/m"})]


def test_another_machine_is_told_the_primary_and_this_one_goes_on(rig):
    assert b" 200 " in _plain(rig.port, MODELS)
    head, _, body = _plain(rig.port, MODELS, ANOTHER_MACHINE).partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.1 403 ")
    error = json.loads(body)
    assert (error["type"], error["error"]["code"]) == ("error", "primary_only")
    assert "serves only its primary, node-" in error["error"]["message"]
    # A second request on the connection of a refused one is not read as one.
    twice = _plain(rig.port, MODELS.replace(b"Connection: close\r\n", b"") * 2, ANOTHER_MACHINE)
    assert twice.count(b"HTTP/1.1 ") == 1 and b"org" not in twice
