"""The node's embedding service: its limits, its answers, and one text at a time (CL-60)."""

import base64
import http.client
import json
import socket
import struct
import threading

import pytest

from dreamference.chat.embedding import EmbeddingService
from dreamference.chat.embedding import limits as module


class Words:
    """A stand-in model: a token for each word; it notes how many texts are in it at once."""

    def __init__(self):
        self.now = self.most = 0
        self.asked = []
        self.hold = None

    def tokens(self, text):
        return [len(word) for word in text.split()]

    def vector(self, tokens):
        self.now += 1
        self.most = max(self.most, self.now)
        self.asked.append(tokens)
        if self.hold is not None:
            self.hold.wait(10)
        self.now -= 1
        if tokens == [13]:
            raise ValueError("secret detail")
        return [3.0, 4.0] + [0.0] * (module.DIMENSIONS - 2)


@pytest.fixture
def served():
    service = EmbeddingService(Words())
    server = service.server("127.0.0.1", 0)
    threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
    service.port = server.server_address[1]
    yield service
    server.shutdown()
    server.server_close()


def ask(service, body, path="/v1/embeddings"):
    client = http.client.HTTPConnection("127.0.0.1", service.port, timeout=20)
    raw = body if isinstance(body, bytes) else json.dumps(body).encode()
    client.request("POST", path, raw, {"Content-Type": "application/json"})
    answer = client.getresponse()
    found = answer.status, json.loads(answer.read())
    client.close()
    return found


def test_texts_come_back_in_order_with_unit_vectors_and_their_tokens(served):
    status, found = ask(served, {"model": "any", "input": ["one two", "three"]})
    assert status == 200 and [entry["index"] for entry in found["data"]] == [0, 1]
    assert found["data"][0]["embedding"][:3] == [0.6, 0.8, 0.0]
    assert len(found["data"][0]["embedding"]) == 768
    assert found["usage"] == {"prompt_tokens": 3, "total_tokens": 3}
    assert found["model"] == module.MODEL_ID and served.embedder.asked == [[3, 3], [5]]


def test_base64_and_fewer_dimensions(served):
    asked = {"input": "one", "encoding_format": "base64", "dimensions": 1}
    _, found = ask(served, asked)
    raw = base64.b64decode(found["data"][0]["embedding"])
    assert struct.unpack("<1f", raw) == (1.0,)  # cut to one number and of length one again


@pytest.mark.parametrize(
    ("asked", "sentence"),
    [
        (b"{", "not JSON"),
        ([], "JSON object"),
        ({}, "`input`"),
        ({"input": []}, "`input`"),
        ({"input": ["a", ""]}, "not empty"),
        ({"input": [1, 2]}, "check_embedding_ctx_length=False"),
        ({"input": [[1, 2]]}, "check_embedding_ctx_length=False"),
        ({"input": ["a"] * 2049}, "2048"),
        ({"input": "a", "dimensions": 769}, "768"),
        ({"input": "a", "dimensions": True}, "768"),
        ({"input": "a", "encoding_format": "int8"}, "base64"),
        ({"input": ["a", "a " * 2049]}, "Text 1 of `input` has more tokens (2049)"),
        ({"input": "a" * (2048 * 64 + 1)}, "Text 0"),
        ({"input": ["a " * 2048] * 49}, "100000"),
    ],
)
def test_what_cannot_be_served_is_refused_by_name_before_any_work(served, asked, sentence):
    status, found = ask(served, asked)
    assert status == 400 and sentence in found["error"]["message"]
    assert served.embedder.asked == []


def test_a_body_over_the_limit_is_refused_unread(served, monkeypatch):
    monkeypatch.setattr(module, "MAX_BODY", 8)
    assert ask(served, {"input": "longer than that"})[0] == 413


def test_the_models_failure_is_an_answer_without_its_detail(served):
    status, found = ask(served, {"input": "a" * 13})
    assert status == 500 and "secret" not in json.dumps(found)
    assert ask(served, {"input": "fine"})[0] == 200  # and the next request is served


def test_callers_wait_in_line_and_one_text_is_in_the_model_at_a_time(served):
    found = []
    ways = [
        threading.Thread(target=lambda: found.append(ask(served, {"input": ["a", "b"]})[0]))
        for _ in range(6)
    ]
    for way in ways:
        way.start()
    for way in ways:
        way.join(20)
    assert found == [200] * 6 and served.embedder.most == 1


def test_callers_are_held_while_the_server_is_late_to_accept():
    service = EmbeddingService(Words())
    server = service.server("127.0.0.1", 0)
    callers = []
    try:
        # Nothing accepts yet, as when the server's thread has no turn under load. Linux then leaves a
        # caller over the queue unconnected; macOS resets it, and the server never hears of it.
        for _ in range(16):
            client = http.client.HTTPConnection("127.0.0.1", server.server_address[1], timeout=5)
            callers.append(client)
            client.request("POST", "/v1/embeddings", json.dumps({"input": "a"}))
        threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
        try:
            found = []
            for client in callers:
                client.sock.settimeout(20)
                found.append(client.getresponse().status)
        finally:
            server.shutdown()
        assert found == [200] * 16
    finally:
        for client in callers:
            client.close()
        server.server_close()


def test_a_full_line_is_a_refusal_that_can_be_tried_again(served, monkeypatch):
    monkeypatch.setattr(module, "WAIT_SECONDS", 0.05)
    for _ in range(module.MAX_REQUESTS):
        assert served.places.acquire(blocking=False)
    assert ask(served, {"input": "a"})[0] == 429
    served.places.release()
    assert ask(served, {"input": "a"})[0] == 200


def test_the_work_ends_when_the_caller_has_hung_up(served):
    served.embedder.hold = threading.Event()
    client = http.client.HTTPConnection("127.0.0.1", served.port, timeout=20)
    client.request("POST", "/v1/embeddings", json.dumps({"input": ["a"] * 50}))
    while not served.embedder.asked:
        pass
    client.close()
    served.embedder.hold.set()
    assert ask(served, {"input": "b b"})[0] == 200
    assert len(served.embedder.asked) < 50


def test_embedding_caller_check_accepts_high_descriptor():
    fcntl = pytest.importorskip("fcntl")
    resource = pytest.importorskip("resource")
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    if hard != resource.RLIM_INFINITY and hard <= 1024:
        pytest.skip("the hard descriptor limit does not permit a socket above 1023")
    raise_soft_limit = soft != resource.RLIM_INFINITY and soft <= 1024
    if raise_soft_limit:
        resource.setrlimit(resource.RLIMIT_NOFILE, (1025, hard))
    try:
        service = EmbeddingService(Words())
        caller, peer = socket.socketpair()
        with caller, peer:
            descriptor = fcntl.fcntl(caller, fcntl.F_DUPFD, 1024)
            with socket.socket(fileno=descriptor) as high:
                assert service.answer({"input": "live"}, high)["usage"]["total_tokens"] == 1
                peer.close()
                assert service.gone(high)
    finally:
        if raise_soft_limit:
            resource.setrlimit(resource.RLIMIT_NOFILE, (soft, hard))


def test_cancelled_embedding_waiter_leaves_slot_for_live_request(served, monkeypatch):
    from dreamference.chat.embedding.embedding_handler import EmbeddingHandler

    entered = threading.Event()
    departed = threading.Event()
    parsed = threading.Event()
    post = EmbeddingHandler.do_POST
    body = EmbeddingHandler.asked

    def observe_post(handler):
        if handler.headers.get("X-Test-Waiter") is None:
            return post(handler)
        entered.set()
        try:
            return post(handler)
        finally:
            departed.set()

    def observe_body(handler):
        if handler.headers.get("X-Test-Waiter") is not None:
            parsed.set()
        return body(handler)

    monkeypatch.setattr(EmbeddingHandler, "do_POST", observe_post)
    monkeypatch.setattr(EmbeddingHandler, "asked", observe_body)
    monkeypatch.setattr(module, "WAIT_SECONDS", 10)
    for _ in range(module.MAX_REQUESTS):
        assert served.places.acquire(blocking=False)
    try:
        with socket.create_connection(("127.0.0.1", served.port), timeout=5) as caller:
            caller.sendall(
                b"POST /v1/embeddings HTTP/1.1\r\n"
                b"Host: localhost\r\nContent-Length: 16\r\nX-Test-Waiter: closed\r\n\r\n"
            )
            if not entered.wait(5):
                pytest.fail("the request did not reach the handler", pytrace=False)
        assert departed.wait(2), "the disconnected caller is still waiting for a worker slot"
    finally:
        for _ in range(module.MAX_REQUESTS):
            served.places.release()
    assert not parsed.is_set()
    assert ask(served, {"input": "live"})[0] == 200


def test_health_says_that_the_model_is_loaded(served):
    client = http.client.HTTPConnection("127.0.0.1", served.port, timeout=20)
    client.request("GET", "/health")
    assert client.getresponse().status == 200
    client.close()
    assert ask(served, {}, path="/elsewhere")[0] == 404
