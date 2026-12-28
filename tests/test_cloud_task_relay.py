"""The relay between a cloud task and the gate (tracker #1337): model calls only, one per connection."""

import json
import socket
import threading
import time

import pytest

from dreamference.remote.cloud_task_relay import BODY_LIMIT, CONNECTIONS, HEAD_LIMIT, ModelRelay

TOKEN = "ragon-task-" + "a" * 43
OTHER = "ragon-task-" + "b" * 43
ANSWER = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok"


class Gate:
    """Takes what the relay sends, whole, and answers it."""

    def __init__(self):
        self.seen = []
        self.said = ANSWER
        self.hold = threading.Event()
        self.hold.set()
        self.server = socket.create_server(("127.0.0.1", 0))
        self.address = self.server.getsockname()
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            try:
                one, _ = self.server.accept()
            except OSError:
                return
            threading.Thread(target=self.answer, args=(one,), daemon=True).start()

    def answer(self, one):
        with one:
            data = b""
            while b"\r\n\r\n" not in data:
                data += one.recv(65536)
            head, _, rest = data.partition(b"\r\n\r\n")
            lines = head.decode().split("\r\n")
            length = next((int(x[16:]) for x in lines if x.startswith("content-length: ")), 0)
            while len(rest) < length:
                rest += one.recv(65536)
            self.seen.append((lines, rest))
            self.hold.wait(10)
            one.sendall(self.said)


@pytest.fixture
def rig():
    gate = Gate()
    relay = ModelRelay(socket.create_server(("127.0.0.1", 0)), gate.address)
    relay.token = TOKEN
    relay.start()
    yield gate, relay
    gate.hold.set()
    relay.stop()
    gate.server.close()


def send(relay, raw):
    with socket.create_connection(relay.listener.getsockname(), 5) as one:
        one.sendall(raw)
        data = b""
        while chunk := one.recv(65536):
            data += chunk
        return data


def request(first="POST /v1/responses HTTP/1.1", *headers, body=b"{}"):
    lines = [first, "Host: 192.0.2.1:8000", *headers, f"Content-Length: {len(body)}"]
    return "\r\n".join(lines).encode() + b"\r\n\r\n" + body


def test_a_model_call_goes_on_with_the_tasks_token_and_its_body(rig):
    gate, relay = rig
    answer = send(relay, request("POST /v1/responses HTTP/1.1", body=b"x" * 200_000))
    assert answer == b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
    ((lines, body),) = gate.seen
    assert lines[0] == "POST /v1/responses HTTP/1.1" and body == b"x" * 200_000
    assert [x for x in lines if "authorization" in x] == [f"authorization: Bearer {TOKEN}"]
    assert lines[-1] == "connection: close"


def test_a_public_document_is_asked_for_without_the_token(rig):
    gate, relay = rig
    assert send(relay, request("GET /model_info HTTP/1.1", body=b"")).endswith(b"ok")
    assert TOKEN not in str(gate.seen)


@pytest.mark.parametrize(
    "first", ["GET /ragon/v1/info HTTP/1.1", "GET /ragon/v1/info?a=1 HTTP/1.1"]
)
def test_the_nodes_info_offers_a_task_no_accounts(rig, first):
    """A primary on plain HTTP cannot prove its certificate, so `ragon` would start no session."""
    gate, relay = rig
    body = b'{"node_id": "n", "accounts": true}'
    gate.said = b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n%s" % (len(body), body)
    head, _, answer = send(relay, request(first, body=b"")).partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.1 200 OK\r\n")
    assert json.loads(answer) == {"node_id": "n", "accounts": False}
    assert TOKEN not in str(gate.seen)


@pytest.mark.parametrize(
    "said", [ANSWER, b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n", b"junk\r\n"]
)
def test_an_info_the_relay_cannot_read_is_an_error_and_not_a_node_with_accounts(rig, said):
    gate, relay = rig
    gate.said = said
    assert send(relay, request("GET /ragon/v1/info HTTP/1.1", body=b"")).split(b" ")[1] == b"502"


@pytest.mark.parametrize(
    "first",
    [
        "GET /oauth/userinfo HTTP/1.1",
        "POST /oauth/register HTTP/1.1",
        "GET /backend-api/wham/tasks/list HTTP/1.1",
        "POST /backend-api/wham/tasks HTTP/1.1",
        "GET / HTTP/1.1",
        "GET /metrics HTTP/1.1",
        "GET /v1/responses HTTP/1.1",
        "POST /v1/models HTTP/1.1",
        "POST /v1/responses/../../oauth/register HTTP/1.1",
        "POST /v1/%72esponses HTTP/1.1",
        "POST //v1/responses HTTP/1.1",
        "POST /v1/responses#x HTTP/1.1",
        "POST http://127.0.0.1:8000/v1/responses HTTP/1.1",
        "CONNECT 127.0.0.1:22 HTTP/1.1",
        "DELETE /v1/responses HTTP/1.1",
        "POST /v1/responses HTTP/1.0",
        "POST  /v1/responses HTTP/1.1",
        "junk",
    ],
)
def test_every_other_request_stops_at_the_relay(rig, first):
    gate, relay = rig
    assert send(relay, request(first)).split(b" ")[1] in (b"400", b"403")
    assert gate.seen == []


@pytest.mark.parametrize(
    "header",
    [
        f"Authorization: Bearer {OTHER}",
        "Authorization: Bearer sk-ragon-somebody",
        "Authorization: Basic eDp5",
        "api-key: sk-ragon-somebody",
    ],
)
def test_another_credential_is_refused_even_beside_the_tasks_own(rig, header):
    gate, relay = rig
    for extra in ((), (f"Authorization: Bearer {TOKEN}",)):
        asked = request("POST /v1/responses HTTP/1.1", *extra, header)
        assert send(relay, asked).startswith(b"HTTP/1.1 401 ")
    assert gate.seen == []


def test_the_marks_the_gate_trusts_do_not_pass(rig):
    gate, relay = rig
    marks = ("X-Ragon-Local: 1", "X-Ragon-Peer: 127.0.0.1", "Cookie: a=b", "X-Forwarded-For: ::1")
    assert send(relay, request("POST /v1/responses HTTP/1.1", *marks)).endswith(b"ok")
    ((lines, _),) = gate.seen
    names = {line.partition(":")[0] for line in lines[1:]}
    assert names == {"host", "content-length", "authorization", "connection"}


@pytest.mark.parametrize(
    "raw",
    [
        request() + b"GET /oauth/userinfo HTTP/1.1\r\n\r\n",
        request("POST /v1/responses HTTP/1.1", "Transfer-Encoding: chunked"),
        request("POST /v1/responses HTTP/1.1", "Content-Length: 0"),
        request("POST /v1/responses HTTP/1.1", "X: a\nX-Ragon-Local: 1"),
        request("POST /v1/responses HTTP/1.1", "X: a\rX-Ragon-Local: 1"),
        request("POST /v1/responses HTTP/1.1", " folded"),
        request("POST /v1/responses HTTP/1.1", "Bad Name: x"),
        b"POST /v1/responses HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
        b"POST /v1/responses HTTP/1.1\r\nContent-Length: 0x2\r\n\r\n",
        b"POST /v1/responses HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % (BODY_LIMIT + 1),
        b"POST /v1/responses HTTP/1.1\r\nX: " + b"a" * (HEAD_LIMIT + 1),
    ],
)
def test_a_request_that_could_hide_a_second_one_is_refused_whole(rig, raw):
    gate, relay = rig
    assert send(relay, raw)[9:12] in (b"400", b"411", b"413", b"431")
    assert gate.seen == []


def test_before_the_sign_in_no_model_call_goes_through(rig):
    gate, relay = rig
    relay.token = None
    assert send(relay, request()).startswith(b"HTTP/1.1 401 ")
    assert gate.seen == []


def test_the_end_of_the_task_cuts_a_call_that_is_under_way(rig):
    gate, relay = rig
    gate.hold.clear()
    with socket.create_connection(relay.listener.getsockname(), 5) as one:
        one.sendall(request())
        end = time.monotonic() + 5
        while not gate.seen and time.monotonic() < end:
            time.sleep(0.01)
        address = relay.listener.getsockname()
        relay.stop()
        assert one.recv(100) == b""
    with pytest.raises(OSError):
        socket.create_connection(address, 1)


def test_a_task_holds_no_more_than_its_connections(rig):
    gate, relay = rig
    gate.hold.clear()
    held = [
        socket.create_connection(relay.listener.getsockname(), 5) for _ in range(CONNECTIONS + 4)
    ]
    for one in held:
        one.sendall(request())
    end = time.monotonic() + 5
    while len(gate.seen) < CONNECTIONS and time.monotonic() < end:
        time.sleep(0.01)
    time.sleep(0.1)
    assert len(gate.seen) == CONNECTIONS
    gate.hold.set()
    for one in held:
        one.settimeout(10)
        assert one.recv(9) == b"HTTP/1.1 "
        one.close()
