"""Night Shift's judge and the image ranker reach a Model Gate that has accounts (AUDIT 28, 29).

The stand-in gate here does what `ModelGateService` does with accounts on: it serves HTTPS signed
by the node's CA and answers 401 to a `/v1/chat/completions` request without `Authorization: Bearer`.
"""

import io
import json
import ssl
import threading
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import ClassVar
from unittest.mock import Mock

import pytest

from dreamference.chat.image_search_service import VisionRanker
from dreamference.night_shift.chooser_candidate import ChooserCandidate
from dreamference.night_shift.night_shift_chooser import NightShiftChooser
from dreamference.vllm_server.model_gate_tls import ModelGateTls

KEY = "sk-ragon-test-service-key"


class _Gate(BaseHTTPRequestHandler):
    seen: ClassVar[list[dict]] = []
    refused = 0

    def log_message(self, *args):
        pass

    def _json(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self._json(200, {"data": [{"id": "m"}]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.headers.get("Authorization") != f"Bearer {KEY}":
            type(self).refused += 1
            return self._json(401, {"error": "auth refused"})
        type(self).seen.append(body)
        text = body["messages"][-1]["content"]
        if isinstance(text, list):
            return self._json(200, {"choices": [{"message": {"content": "[1]"}}]})
        better_is_b = "GOOD" in text.split("<solution_B>")[1]
        answer = "RATING_A: 1\nRATING_B: 9" if better_is_b else "RATING_A: 9\nRATING_B: 1"
        return self._json(200, {"choices": [{"message": {"content": answer}}]})


@pytest.fixture
def gate(tmp_path, monkeypatch):
    home = tmp_path / "home"
    tls = home / ".local/share/dreamference/tls"
    tls.mkdir(parents=True)
    ModelGateTls.create_ca(tls)
    ModelGateTls.create_server_certificate(tls, ["localhost"])
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))  # Windows resolves `~` from this, not HOME
    monkeypatch.setenv("RAGON_API_KEY", KEY)
    _Gate.seen, _Gate.refused = [], 0
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Gate)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(tls / "server.pem", tls / "server.key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"https://localhost:{server.server_address[1]}", tls / "ca.pem"
    server.shutdown()


@pytest.mark.parametrize(
    ("base", "signed"),
    [
        ("http://lane.invalid", False),
        ("http://localhost.lane.invalid", False),
        ("https://lane.invalid", True),
        ("http://localhost", True),
        ("http://[::1]", True),
        ("http://127.0.0.1", True),
    ],
)
def test_judge_limits_bearer_to_https_or_loopback(base, signed, monkeypatch):
    opener = Mock()
    opener.open.side_effect = [io.BytesIO(b'{"data":[{"id":"m"}]}'), io.BytesIO(b"{}")]
    monkeypatch.setattr(NightShiftChooser, "gate_opener", lambda: opener)
    monkeypatch.setenv("RAGON_API_KEY", KEY)
    judge = NightShiftChooser.server_judge(base, "fix it")
    judge(ChooserCandidate("a", "one", []), ChooserCandidate("b", "two", []))
    requests = [call.args[0] for call in opener.open.call_args_list]
    assert len(requests) == 2
    for request in requests:
        assert request.get_header("Authorization") == (f"Bearer {KEY}" if signed else None)
        assert "Authorization" not in request.headers  # urllib copies these on redirects


def test_the_server_judge_signs_in_and_trusts_the_node_ca(gate):
    base, _ = gate
    log: list[dict] = []
    compare = NightShiftChooser.server_judge(base, "fix it", seed=1, timeout=10, log=log)
    rated = compare(
        ChooserCandidate("a1", "BAD patch", []), ChooserCandidate("a2", "GOOD patch", [])
    )
    assert rated == (1.0, 9.0), log
    assert _Gate.refused == 0 and _Gate.seen


@pytest.mark.parametrize("path", ["/models", "/chat/completions"])
def test_the_server_judge_refuses_oversized_replies(monkeypatch, path):
    replies = {
        "/models": b'{"data":[{"id":"m"}]}',
        "/chat/completions": json.dumps(
            {"choices": [{"message": {"content": "RATING_A: 1\nRATING_B: 9"}}]}
        ).encode(),
    }
    replies[path] = replies[path].ljust(1024 * 1024 + 1)
    opener = Mock()
    opener.open.side_effect = [io.BytesIO(reply) for reply in replies.values()]
    monkeypatch.setattr(NightShiftChooser, "gate_opener", lambda: opener)
    log = []
    compare = NightShiftChooser.server_judge("http://localhost", "fix it", log=log)
    assert compare(ChooserCandidate("a", "x", []), ChooserCandidate("b", "y", [])) is None
    assert "byte limit" in log[0]["error"]
    assert opener.open.call_count == (1 if path == "/models" else 2)


def test_without_a_key_the_gate_refuses_so_the_stand_in_is_a_real_check(gate, monkeypatch):
    base, _ = gate
    monkeypatch.setenv("RAGON_API_KEY", "")
    monkeypatch.setattr(NightShiftChooser, "gate_credential", staticmethod(lambda: None))
    log: list[dict] = []
    compare = NightShiftChooser.server_judge(base, "fix it", seed=1, timeout=10, log=log)
    assert compare(ChooserCandidate("a1", "x", []), ChooserCandidate("a2", "GOOD", [])) is None
    assert _Gate.refused >= 1


@pytest.mark.parametrize(
    ("base", "api_key", "signed"),
    [
        ("http://model.invalid", KEY, False),
        ("http://localhost.model.invalid", KEY, False),
        ("https://model.invalid", KEY, True),
        ("http://localhost", KEY, True),
        ("http://127.0.0.1", KEY, True),
        ("http://[::1]", KEY, True),
        ("https://model.invalid", "", False),
    ],
)
def test_the_vision_ranker_only_attaches_the_key_to_https_or_direct_loopback(
    base, api_key, signed, monkeypatch
):
    reply = b'{"choices":[{"message":{"content":"[1]"}}]}'
    direct_open = Mock(return_value=io.BytesIO(reply))
    standard_open = Mock(return_value=io.BytesIO(reply))
    build_opener = Mock(return_value=Mock(open=direct_open))
    monkeypatch.setattr(urllib.request, "build_opener", build_opener)
    monkeypatch.setattr(urllib.request, "urlopen", standard_open)

    assert VisionRanker(base + "/v1", "m", api_key=api_key).rank("cat", [b"a", b"b"]) == [1]

    if signed:
        direct_open.assert_called_once()
        standard_open.assert_not_called()
        assert build_opener.call_args.args[0].proxies == {}
        request = direct_open.call_args.args[0]
        assert request.get_header("Authorization") == f"Bearer {KEY}"
        assert "Authorization" not in request.headers  # urllib copies these on redirects
    else:
        standard_open.assert_called_once()
        direct_open.assert_not_called()
        assert standard_open.call_args.args[0].get_header("Authorization") is None


def test_the_vision_ranker_sends_the_key_and_filters_by_the_answer(gate):
    base, ca = gate
    ranker = VisionRanker(base + "/v1", "m", api_key=KEY, ca_file=str(ca))
    assert ranker.rank("cat", [b"a", b"b", b"c"]) == [1]
    assert _Gate.refused == 0
    keyless = VisionRanker(base + "/v1", "m", ca_file=str(ca))
    assert keyless.rank("cat", [b"a", b"b", b"c"]) == [0, 1, 2]
    assert _Gate.refused == 1


def test_the_sidecar_hands_the_ranker_the_key_and_the_ca(tmp_path, monkeypatch):
    from dreamference.chat.image_search_sidecar import ImageSearchSidecar

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # Windows resolves `~` from this, not HOME
    assert "RAGON_VISION_KEY" in ImageSearchSidecar.run_command("https://h:8000/v1", "m", False)
    ca = tmp_path / ".local/share/dreamference/tls/ca.pem"
    ca.parent.mkdir(parents=True)
    ca.write_text("pem")
    argv = ImageSearchSidecar.run_command("https://h:8000/v1", "m", False)
    assert f"{ca}:/gate-ca.pem:ro" in argv and "RAGON_VISION_CA=/gate-ca.pem" in argv
