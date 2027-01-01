"""Force the two scheduling failures repaired by the port and receive tests."""

import asyncio
import socket
import threading
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, HTTPServer
from types import SimpleNamespace

import pytest

from tests import test_front_door, test_model_gate
from tests.test_front_door import cluster, links  # noqa: F401 - shared pytest fixtures
from tests.test_group_endpoint_forward import authority, nodes, primary  # noqa: F401


class LateListener(BaseHTTPRequestHandler):
    """Answer on a port after a probe has let it go."""

    def do_POST(self):
        """Return a successful response so a refusal assertion cannot pass."""
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()


def test_refusal_survives_a_competing_bind(tmp_path, monkeypatch):
    """Take the picked port the instant its TCP reservation is released."""
    with ExitStack() as cleanup:
        occupied = []

        class RacingSocket(socket.socket):
            def bind(self, address):
                super().bind(address)
                self.picked = self.getsockname() if address == ("127.0.0.1", 0) else None

            def close(self):
                address = getattr(self, "picked", None)
                self.picked = None
                super().close()
                if address is not None:
                    server = HTTPServer(address, LateListener)
                    cleanup.callback(server.server_close)
                    thread = threading.Thread(target=server.serve_forever)
                    thread.start()
                    cleanup.callback(thread.join, 10)
                    cleanup.callback(server.shutdown)
                    occupied.append(address)

        namespace = vars(socket) | {"socket": RacingSocket}
        monkeypatch.setattr(test_model_gate, "socket", SimpleNamespace(**namespace))
        test_model_gate.test_an_auth_route_with_no_accounts_service_answers_503_unreachable(
            tmp_path
        )
        assert len(occupied) == 1


def test_response_survives_a_delayed_read(cluster, monkeypatch):  # noqa: F811 - shared fixture
    """Delay each read past the old deadline while keeping the real HTTP exchange."""
    head = test_front_door.Browser.head

    async def delayed_head(browser):
        await asyncio.sleep(0.75)
        return await head(browser)

    monkeypatch.setattr(test_front_door.Browser, "head", delayed_head)
    test_front_door.test_a_repetition_whose_node_fails_gets_the_nodes_answer(cluster, monkeypatch)


@pytest.mark.xfail(
    strict=True, reason="bug #6630: delayed-read test lacks the fixture platform mark"
)
def test_delayed_read_respects_the_certificate_fixture_platform():
    marks = getattr(test_response_survives_a_delayed_read, "pytestmark", ())
    assert test_front_door.pytestmark.mark in marks
