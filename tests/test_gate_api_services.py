"""Embeddings, speech to text and text to speech at the node's front (RAGON_CLAUDE_API row CA17).

The gate and its accounts are the real ones; a stand-in plays each of the node's services.
"""

import csv
import http.client
import json
import shutil
import socket
import subprocess
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from api_service import EMBEDDED, HEARD, SPEECH, ApiService, staged
from test_model_gate_claude_access import LAN, OVERLAY, Node

from dreamference.chat.embedding import MODEL_ID, EmbeddingService
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate, model_gate_api_services
from dreamference.vllm_server.model_gate_service import API_SERVICE_PATHS

SOURCES = model_gate.CLAUDE_SOURCES
TABLES = Path(__file__).parent / "fixtures" / "gate_ca0"
EMBEDDINGS, TRANSCRIPTIONS, SPOKEN = (
    "/v1/embeddings",
    "/v1/audio/transcriptions",
    "/v1/audio/speech",
)
NAMES = {EMBEDDINGS: "embeddings", TRANSCRIPTIONS: "transcriptions", SPOKEN: "speech"}
PATHS = list(NAMES)
SOUND = b"RIFF\x00\x01--edge\r\nname=model\r\n\xff\xfe"
FORM = (
    b'--XyZ\r\nContent-Disposition: form-data; name="model"\r\n\r\nwhisper-1\r\n'
    b'--XyZ\r\nContent-Disposition: form-data; name="file"; filename="model"\r\n'
    b"Content-Type: audio/wav\r\n\r\n" + SOUND + b"\r\n--XyZ--\r\n"
)
ASKED = {
    EMBEDDINGS: ("application/json", b'{"model": "text-embedding-3-small", "input": "ping"}'),
    TRANSCRIPTIONS: ("multipart/form-data; boundary=XyZ", FORM),
    SPOKEN: ("application/json", b'{"model": "tts-1", "voice": "alloy", "input": "ping"}'),
}
ANSWERS = {
    EMBEDDINGS: ("application/json", json.dumps(EMBEDDED).encode()),
    TRANSCRIPTIONS: ("application/json", json.dumps(HEARD).encode()),
    SPOKEN: ("audio/mpeg", SPEECH),
}
KINDS = {400: "invalid_request_error", 413: "invalid_request_error", 429: "rate_limit_error"}


class Front(Node):
    """A node with the three services behind its front, and a key of its own."""

    def __init__(self, monkeypatch, switched_on=True):
        super().__init__(monkeypatch, switched_on)
        self.enforce()
        self.services = {path: ApiService() for path in PATHS}
        for path, service in self.services.items():
            kind, body = ANSWERS[path]
            service.says(body, kind=kind)
        self.secret, self.reference = self.key()
        self.stage()

    def stage(self, without=(), claude_api=True):
        ports = {NAMES[p]: s.port for p, s in self.services.items() if p not in without}
        staged(self.state, ports, claude_api=claude_api)

    def post(self, path, headers=None, body=None, method="POST"):
        """One request with the node's key; its status, headers and raw body."""
        kind, asked = ASKED[path]
        given = {"Content-Type": kind, "Authorization": f"Bearer {self.secret}"}
        given = {**given, **(headers or {})}
        client = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        sent = {name: value for name, value in given.items() if value is not None}
        client.request(method, path, asked if body is None else body, sent)
        answer = client.getresponse()
        text = answer.read()
        client.close()
        return answer.status, answer.headers, text

    def close(self):
        super().close()
        for service in self.services.values():
            service.stop()


@pytest.fixture
def front(monkeypatch):
    running = Front(monkeypatch)
    yield running
    running.close()


def refused(answer, status, kind, code=None):
    """The sentence of a refusal, which has the shape of the API of these routes."""
    got, headers, text = answer
    error = json.loads(text)["error"]
    assert (got, error["type"], error["code"], error["param"]) == (status, kind, code, None), error
    assert headers["x-request-id"] == headers["request-id"]
    return error["message"]


# -- an answer ------------------------------------------------------------------------------------


@pytest.mark.parametrize("path", PATHS)
def test_the_services_answer_comes_back_and_no_credential_goes_there(front, path):
    others = {"api-key": front.secret, "x-api-key": front.secret, "Cookie": "a=b"}
    status, headers, body = front.post(path, others)
    kind, expected = ANSWERS[path]
    assert (status, headers["Content-Type"], body) == (200, kind, expected)
    assert headers["x-request-id"].startswith("req_")
    assert front.engine.generated == []
    ((asked, given, sent),) = front.services[path].seen
    assert asked == path
    assert set(map(str.lower, given)) == {
        "host",
        "connection",
        "content-length",
        "content-type",
        "accept",
    }
    assert given["Content-Type"] == ASKED[path][0]
    if path != TRANSCRIPTIONS:
        assert sent == ASKED[path][1]
        assert headers["ragon-compat"] is None


def test_a_transcription_names_the_services_own_model(front):
    _, headers, _ = front.post(TRANSCRIPTIONS)
    ((_, _, sent),) = front.services[TRANSCRIPTIONS].seen
    assert sent == FORM.replace(b"whisper-1", b"served/speech-to-text")  # the sound is untouched
    assert headers["ragon-compat"] == "mapped=model"
    assert headers["ragon-served-model"] == "served/speech-to-text"


@pytest.mark.parametrize("path", [TRANSCRIPTIONS, SPOKEN])
def test_a_streamed_answer_arrives_as_it_is_sent(front, path):
    events = [b'data: {"type": "one"}\n\n', b'data: {"type": "two"}\n\n']
    front.services[path].streams(events, "text/event-stream")
    status, headers, body = front.post(path)
    assert (status, headers["Content-Type"]) == (200, "text/event-stream")
    assert headers["Transfer-Encoding"] == "chunked"
    assert body == b"".join(events)


@pytest.mark.xfail(
    strict=True,
    reason="bug #4696: concurrent speech requests are forwarded without admission control",
)
def test_three_speech_requests_do_not_overload_the_speech_service(front, monkeypatch):
    service = front.services[SPOKEN]
    speak = service.serve
    lock = threading.Lock()
    release = threading.Event()
    overloaded = threading.Event()
    start = threading.Barrier(3)
    active = 0

    def serve(handler):
        nonlocal active
        with lock:
            active += 1
            if active > 2:
                overloaded.set()
        try:
            release.wait(5)
            speak(handler)
        finally:
            with lock:
                active -= 1

    monkeypatch.setattr(service, "serve", serve)
    body = json.dumps(
        {
            "model": "tts-1",
            "voice": "alloy",
            "input": "A sentence. " * 330,
            "response_format": "wav",
        }
    ).encode()

    def post():
        start.wait(timeout=5)
        return front.post(SPOKEN, body=body)

    with ThreadPoolExecutor(max_workers=3) as pool:
        requests = [pool.submit(post) for _ in range(3)]
        try:
            overloaded.wait(2)
        finally:
            release.set()
        answers = [request.result(timeout=10) for request in requests]

    assert not overloaded.is_set(), "the speech sidecar received three simultaneous requests"
    successes = 0
    for status, _, text in answers:
        if status == 200:
            assert text == SPEECH
            successes += 1
        else:
            assert status in (429, 503)
            assert json.loads(text)["error"]["message"]
    assert successes >= 2


def test_an_answer_that_breaks_off_is_not_taken_as_whole(front):
    front.services[SPOKEN].streams([b"half"], "audio/mpeg", breaks=True)
    with pytest.raises((http.client.IncompleteRead, ConnectionError)):
        front.post(SPOKEN)


def test_a_client_that_leaves_ends_the_services_work(front):
    service = front.services[EMBEDDINGS]
    service.held = threading.Event()
    kind, body = ASKED[EMBEDDINGS]
    head = (
        f"POST {EMBEDDINGS} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {front.secret}\r\n"
        f"Content-Type: {kind}\r\nContent-Length: {len(body)}\r\n\r\n"
    )
    with socket.create_connection(("127.0.0.1", front.port), timeout=10) as client:
        client.sendall(head.encode() + body)
        while not service.seen:
            assert not service.left.wait(0.01)
    assert service.left.wait(10)


# -- no service -----------------------------------------------------------------------------------


@pytest.mark.parametrize("path", PATHS)
def test_a_missing_service_is_a_typed_error(front, path):
    front.stage(without=[path])
    answer = front.post(path)
    assert "This node has no " in refused(answer, 503, "server_error", "service_unavailable")
    assert answer[1]["x-should-retry"] == "false"
    assert front.engine.seen == []
    for other in set(PATHS) - {path}:
        assert front.post(other)[0] == 200


@pytest.mark.parametrize("path", PATHS)
def test_a_service_that_does_not_run_is_a_typed_error(front, path):
    front.services[path].stop()
    answer = front.post(path)
    sentence = refused(answer, 503, "server_error", "service_unavailable")
    assert "is not running" in sentence
    assert ("ragon-admin voice start" in sentence) == (path == TRANSCRIPTIONS)
    assert answer[1]["x-should-retry"] == "true"


@pytest.mark.parametrize("entry", [None, [], {"port": "8100"}, {"port": True}, {"port": 70000}])
def test_a_port_that_is_none_is_no_service(front, entry):
    kept = {"claude_api": True, "api_services": {"embeddings": entry}}
    (front.state / "node.json").write_text(json.dumps(kept), encoding="utf-8")
    refused(front.post(EMBEDDINGS), 503, "server_error", "service_unavailable")


def entry_of(front, path, **entry):
    """`node.json` with one service of the node's own, whose model is named."""
    kept = {"claude_api": True, "api_services": {NAMES[path]: entry}}
    (front.state / "node.json").write_text(json.dumps(kept), encoding="utf-8")


@pytest.mark.parametrize("path", [EMBEDDINGS, SPOKEN])
def test_a_platform_without_the_service_is_named(front, path):
    entry_of(front, path, platform="macOS")
    sentence = refused(front.post(path), 503, "server_error", "service_unavailable")
    assert "macOS nodes yet" in sentence


@pytest.mark.parametrize("path", [EMBEDDINGS, SPOKEN])
def test_a_service_of_the_node_that_does_not_run_says_what_starts_it(front, path):
    entry_of(front, path, port=front.services[path].port, model="own/model")
    front.services[path].stop()
    sentence = refused(front.post(path), 503, "server_error", "service_unavailable")
    assert "is not running" in sentence and "ragon-admin server start" in sentence


def test_a_model_that_is_not_fetched_yet_is_a_service_that_is_not_ready(front):
    entry_of(front, SPOKEN, port=front.services[SPOKEN].port, model="own/model")
    front.services[SPOKEN].says({"detail": "Model 'own/model' is not installed locally"}, 404)
    answer = front.post(SPOKEN)
    sentence = refused(answer, 503, "server_error", "service_unavailable")
    assert "does not have its model yet" in sentence and answer[1]["x-should-retry"] == "true"


@pytest.mark.parametrize(
    ("voice", "sent", "mapped"),
    [("nova", "af_nova", "voice"), ("af_heart", "af_heart", None), (None, None, None)],
)
def test_the_nodes_own_model_and_voice_take_the_place_of_the_vendors(front, voice, sent, mapped):
    entry_of(front, SPOKEN, port=front.services[SPOKEN].port, model="own/model")
    asked = {"model": "gpt-4o-mini-tts", "voice": voice, "input": "ping"}
    status, headers, _ = front.post(SPOKEN, body=json.dumps(asked).encode())
    assert status == 200 and headers["ragon-served-model"] == "own/model"
    got = json.loads(front.services[SPOKEN].seen[0][2])
    assert got == {"model": "own/model", "voice": sent, "input": "ping"}
    assert "model" in headers["ragon-compat"]
    assert ("voice" in headers["ragon-compat"]) == (mapped is not None)


@pytest.mark.parametrize("body", [b"{", b"[1]"])
def test_a_body_that_is_no_object_reaches_the_service_as_it_is(front, body):
    entry_of(front, EMBEDDINGS, port=front.services[EMBEDDINGS].port, model="own/model")
    front.post(EMBEDDINGS, body=body)
    assert front.services[EMBEDDINGS].seen[0][2] == body


def test_the_embedding_service_itself_answers_behind_the_gate(front):
    class Model:
        def tokens(self, text):
            return list(range(len(text.split())))

        def vector(self, tokens):
            return [float(len(tokens))] + [0.0] * 767

    server = EmbeddingService(Model()).server("127.0.0.1", 0)
    threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
    try:
        entry_of(front, EMBEDDINGS, port=server.server_address[1], model=MODEL_ID)
        status, headers, text = front.post(EMBEDDINGS)
        assert (status, json.loads(text)["data"][0]["embedding"][0]) == (200, 1.0)
        assert headers["ragon-served-model"] == json.loads(text)["model"] == MODEL_ID
        numbers = front.post(EMBEDDINGS, body=b'{"model": "m", "input": [1, 2]}')
        assert "token numbers" in refused(numbers, 400, "invalid_request_error")
    finally:
        server.shutdown()
        server.server_close()


# -- the rules of the Messages API ----------------------------------------------------------------


@pytest.mark.parametrize("path", PATHS)
def test_a_key_is_needed_and_refused_once_revoked(front, path):
    for headers in ({"Authorization": None}, {"Authorization": "Bearer sk-ragon-wrong"}):
        refused(front.post(path, headers), 401, "invalid_request_error", "invalid_api_key")
    assert front.post(path)[0] == 200
    front.store.revoke_key("t-alice", "work")
    front.service.auth.cache.clear()  # An answer is kept for a minute (AUTH §7).
    sentence = refused(front.post(path), 401, "invalid_request_error", "invalid_api_key")
    assert "Incorrect API key" in sentence
    assert len(front.services[path].seen) == 1
    assert front.secret not in "".join(front.lines)


@pytest.mark.parametrize("path", PATHS)
def test_the_air_gap_and_https_come_first(front, path):
    front.peer = LAN
    sentence = refused(front.post(path), 403, "invalid_request_error", "permission_denied")
    assert "https" in sentence.lower()
    front.https = True
    assert front.post(path)[0] == 200
    front.level, front.peer = "on", OVERLAY
    refused(front.post(path), 403, "invalid_request_error", "permission_denied")
    assert len(front.services[path].seen) == 1


def test_a_keys_use_is_counted(front):
    front.post(EMBEDDINGS)
    front.post(SPOKEN)
    used = dict(zip(model_gate_key_counts(), front.used(front.reference, 2), strict=True))
    assert used["requests"] == 2
    assert used["input_tokens"] == EMBEDDED["usage"]["prompt_tokens"]


def model_gate_key_counts():
    from dreamference.vllm_server import model_gate_key_usage

    return model_gate_key_usage.COUNTS


def test_only_post_is_answered(front):
    answer = front.post(EMBEDDINGS, method="GET", body=b"")
    refused(answer, 405, "invalid_request_error", "method_not_supported")
    assert front.services[EMBEDDINGS].seen == []


def test_a_body_over_the_limit_is_refused(front, monkeypatch):
    monkeypatch.setattr(front.service.load_claude().claude, "BODY_LIMIT", 16)
    refused(front.post(EMBEDDINGS), 413, "invalid_request_error", "request_too_large")
    assert front.services[EMBEDDINGS].seen == []


# -- what a service refuses -----------------------------------------------------------------------


@pytest.mark.parametrize(
    ("status", "said", "sentence"),
    [
        (400, {"error": {"message": "no such voice", "type": "x"}}, "no such voice"),
        (404, {"detail": "no such model"}, "no such model"),
        (422, {"detail": [{"loc": ["body", "file"], "msg": "Field required"}]}, "file: Field"),
        (429, {"error": "slow down"}, "slow down"),
        (500, b"<html>Traceback of /srv/app.py</html>", "service answered with status 500"),
        (503, {"message": "m" * 5000}, "m" * 500),
    ],
)
def test_a_services_refusal_has_the_apis_shape(front, status, said, sentence):
    front.services[SPOKEN].says(said, status)
    kind = {429: "rate_limit_error"}.get(status, "invalid_request_error")
    found = refused(front.post(SPOKEN), status, "server_error" if status >= 500 else kind)
    assert sentence in found and "srv" not in found and len(found) <= 500


@pytest.mark.parametrize("status", [401, 403, 302, 418, 502])
def test_a_refusal_of_the_gate_itself_is_a_bad_gateway(front, status):
    """A caller whose key is good must not be told that it is not."""
    front.services[SPOKEN].says({"error": {"message": "who are you"}}, status)
    found = refused(front.post(SPOKEN), 502, "server_error", "bad_gateway")
    assert "who" not in found and str(status) in found


# -- the switch -----------------------------------------------------------------------------------


@pytest.mark.parametrize("path", PATHS)
def test_with_the_switch_off_no_service_is_asked(monkeypatch, path):
    """The engine has embeddings of its own, so it answers there; the other paths are not on the gate's list."""
    front = Front(monkeypatch, switched_on=False)
    try:
        front.stage(claude_api=False)
        asked = {"Content-Type": "application/json"}  # which the recorded engine reads
        status, headers, body = front.post(path, asked, b'{"input": "ping"}')
        engine_asked = path in [seen[0] for seen in front.engine.seen]
        code = json.loads(body)["error"].get("code")
        expected = (404, None, True) if path == "/v1/embeddings" else (404, "unknown_url", False)
        assert (status, code, engine_asked) == expected
        assert headers["x-request-id"] is None
        assert front.services[path].seen == []
        assert front.service.api_services is None  # never loaded
    finally:
        front.close()


def test_the_services_are_staged_with_the_switch(tmp_path, monkeypatch, capsys):
    monkeypatch.setenv("HOME", str(tmp_path))
    settings = tmp_path / ".config" / "dreamference" / "config.toml"
    settings.parent.mkdir(parents=True)
    settings.write_text("[api_services]\nembeddings_port = 8201\nspeech_port = 8202\n")
    assert "api_services" not in model_gate.ModelGate.node_info()
    settings.write_text(settings.read_text() + "[features]\nclaude_api = true\n")
    speech = {"port": 8100, "model": "Systran/faster-whisper-small"}
    assert model_gate.ModelGate.node_info()["api_services"] == {
        "transcriptions": speech,
        "embeddings": {"port": 8201},
        "speech": {"port": 8202},
    }
    assert capsys.readouterr().err == ""
    for wrong in ('"8201"', "0", "70000", "true"):
        settings.write_text(f"[api_services]\nembeddings_port = {wrong}\n")
        told = NodeSettings.api_services()
        assert "embeddings" not in told and told["transcriptions"] == speech
        assert "embeddings_port" in capsys.readouterr().err
    assert "model_gate_api_services.py" in [path.name for path in model_gate.CLAUDE_SOURCES]
    assert tuple(model_gate_api_services.SERVICES) == API_SERVICE_PATHS


def test_the_routes_load_from_the_gates_own_folder(tmp_path):
    """In its container the gate has the copied files and the standard library, nothing else."""
    for source in Path(model_gate.__file__).parent.glob("model_gate_*.py"):
        if source in SOURCES or not source.name.startswith("model_gate_api_"):
            shutil.copy(source, tmp_path)
    code = f"import sys; sys.path.insert(0, {str(tmp_path)!r}); import model_gate_api_services"
    run = subprocess.run(
        [sys.executable, "-I", "-S", "-c", code],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert run.returncode == 0, run.stderr[-2000:]


# -- the case table -------------------------------------------------------------------------------


def table(name):
    with (TABLES / name).open(encoding="utf-8", newline="") as file:
        return [row for row in csv.reader(file, delimiter="\t") if row]


def rows():
    """Every row that the table has for the three routes: route, kind and case."""
    scopes = {
        row[0]: row[2].removeprefix("POST ")
        for row in table("scopes.tsv")
        if row[1] == "openai" and row[2].removeprefix("POST ") in PATHS
    }
    for vendor, kind, case, target, scope in table("cases.tsv"):
        if vendor == "openai" and target in ("works", "partly"):
            yield from ((scopes[s], kind, case) for s in scope.split(",") if s in scopes)


ROWS = sorted(rows())
BODIES = {
    "CreateEmbeddingResponse": ("application/json", EMBEDDED),
    "CreateTranscriptionResponseJson": ("application/json", HEARD),
    "CreateTranscriptionResponseDiarizedJson": (
        "application/json",
        {**HEARD, "task": "transcribe", "duration": 1.5, "segments": [{"speaker": "A"}]},
    ),
    "CreateTranscriptionResponseVerboseJson": (
        "application/json",
        {**HEARD, "language": "en", "duration": 1.5, "words": [{"word": "hello"}]},
    ),
    "CreateTranscriptionResponseStreamEvent": (
        "text/event-stream",
        b'data: {"type": "transcript.text.done", "text": "hello there"}\n\n',
    ),
    "CreateSpeechResponseStreamEvent": (
        "text/event-stream",
        b'data: {"type": "speech.audio.done"}\n\n',
    ),
}


def test_the_table_has_the_rows_this_suite_was_written_for():
    assert {path: sum(row[0] == path for row in ROWS) for path in PATHS} == {
        EMBEDDINGS: 15,
        TRANSCRIPTIONS: 22,
        SPOKEN: 17,
    }


@pytest.mark.parametrize(("path", "kind", "case"), ROWS)
def test_a_row_of_the_case_table(front, path, kind, case):
    """Each row is put to the node: a route, a status, a request, an answer or a header of one."""
    service = front.services[path]
    parts = case.strip("/").split("/")
    status = parts[1] if kind == "ref" and parts[0] == "response" else case
    if kind == "route" or parts[0] == "request":
        assert front.post(path)[0] == 200 and len(service.seen) == 1
    elif kind == "response-header":
        service.streams([b"a", b"b"], "audio/mpeg")
        assert front.post(path)[1]["Transfer-Encoding"] == "chunked"
    elif status == "200":
        media, said = BODIES.get(parts[-1], ANSWERS[path])
        said = said if isinstance(said, bytes) else json.dumps(said).encode()
        service.says(said, kind=media)
        answer = front.post(path)
        assert (answer[0], answer[1]["Content-Type"], answer[2]) == (200, media, said)
    elif status == "401":
        wrong = {"Authorization": "Bearer sk-ragon-wrong"}
        refused(front.post(path, wrong), 401, "invalid_request_error", "invalid_api_key")
    elif status == "403":
        front.peer = LAN
        refused(front.post(path), 403, "invalid_request_error", "permission_denied")
    else:
        service.says({"error": {"message": "its own words"}}, int(status))
        code = "bad_gateway" if status == "502" else None
        found = refused(front.post(path), int(status), KINDS.get(int(status), "server_error"), code)
        assert code or found == "its own words"
