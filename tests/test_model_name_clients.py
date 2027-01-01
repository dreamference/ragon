"""Model names sent by local clients when the endpoint has its own catalogue."""

import json
import re
import socket
import ssl
import threading
import time
from contextlib import contextmanager, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from subprocess import CompletedProcess
from uuid import uuid4

import pytest
import requests

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.night_shift.chooser_candidate import ChooserCandidate
from dreamference.night_shift.night_shift_chooser import NightShiftChooser
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.node_failed_error import NodeFailedError
from dreamference.node.node_self_test import NodeSelfTest
from scripts import signal_latency_probe
from tests.enterprise_certificates import make_certificates

ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture
def endpoint():
    """Record actual generation requests and advertise a fresh model ID for each test."""
    listed = [f"catalogue/model-{uuid4().hex}"]
    sent = []
    catalogue = {"data": [{"id": name, "object": "model"} for name in listed], "object": "list"}

    class Handler(BaseHTTPRequestHandler):
        def reply(self, body, content_type="application/json"):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/v1/models":
                self.reply(json.dumps(catalogue).encode())
            else:
                self.send_error(404)

        def do_POST(self):
            if self.path not in ("/v1/chat/completions", "/v1/responses"):
                self.send_error(404)
                return
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            sent.append(body.get("model"))
            if body.get("stream"):
                self.reply(
                    b'data: {"choices":[{"delta":{"content":"ready"}}]}\n\ndata: [DONE]\n\n',
                    "text/event-stream",
                )
            elif self.path == "/v1/responses":
                self.reply(
                    json.dumps(
                        {
                            "id": "resp_test",
                            "object": "response",
                            "model": listed[0],
                            "output": [
                                {
                                    "type": "message",
                                    "role": "assistant",
                                    "content": [
                                        {"type": "output_text", "text": "ready", "annotations": []}
                                    ],
                                }
                            ],
                        }
                    ).encode()
                )
            else:
                self.reply(b'{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}]}')

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("localhost", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server.server_address, catalogue, listed, sent
        finally:
            server.shutdown()
            thread.join()


def test_signal_probe_sends_a_listed_model(endpoint):
    (host, port), _, listed, sent = endpoint
    result = signal_latency_probe.main(
        [
            f"http://{host}:{port}",
            "--workers",
            "0",
            "--questions",
            "1",
            "--calls",
            "1",
            "--variant",
            "with",
            "--tool-gap",
            "0",
            "--prompt-tokens",
            "4",
        ]
    )
    assert result == 0
    assert sent == listed


def test_site_assistant_default_sends_a_listed_model(endpoint, monkeypatch, tmp_path):
    (host, port), _, listed, sent = endpoint
    monkeypatch.syspath_prepend(str(ROOT / "scripts" / "site_assistant"))
    import service

    def ask_once(server):
        assert server.assistant.model.complete("system", "question", 5, 2) == "ready"

    monkeypatch.setattr(service.SiteIndex, "from_repository", lambda _: service.SiteIndex([]))
    monkeypatch.setattr(service.AssistantServer, "serve_forever", ask_once)
    service.main(
        [
            "--port",
            "0",
            "--model-url",
            f"http://{host}:{port}/v1",
            "--leads-file",
            str(tmp_path / "leads"),
        ]
    )
    assert sent == listed


def test_direct_node_self_test_sends_a_listed_model(endpoint):
    (host, port), _, listed, sent = endpoint
    engine = ForwardNode("primary", host, port, None, local=True)
    assert NodeSelfTest().generation(engine, floor=None, limit=3) > 0
    assert sent == listed


def test_inspect_skips_generation_when_no_model_is_listed(endpoint):
    (host, port), catalogue, _, sent = endpoint
    catalogue["data"] = []
    url = f"http://{host}:{port}"
    with requests.Session() as session, pytest.raises(ValueError, match="lists no model"):
        model, _ = DreamferenceCLIController._inspect_resolve_model(session, url, {})
        DreamferenceCLIController._inspect_probe_reasoning(
            session, url + "/v1/chat/completions", model, {}
        )
    assert sent == []


def test_night_shift_judge_recovers_after_an_empty_model_list(endpoint):
    (host, port), catalogue, listed, sent = endpoint
    cards = catalogue["data"]
    catalogue["data"] = []
    judge = NightShiftChooser.server_judge(f"http://{host}:{port}", "task")
    candidates = (ChooserCandidate("a", "patch A", []), ChooserCandidate("b", "patch B", []))
    judge(*candidates)
    catalogue["data"] = cards
    judge(*candidates)
    assert sent == listed


def _run_accounts_example(host, port, monkeypatch):
    monkeypatch.setenv("OPENAI_BASE_URL", f"http://{host}:{port}/v1")
    monkeypatch.setenv("OPENAI_API_KEY", "example")
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    (example,) = [
        code
        for code in re.findall(r"^```python\n(.*?)^```", page, re.M | re.S)
        if "responses.create" in code
    ]
    exec(compile(example, "accounts.md", "exec"), {})


def test_accounts_sdk_example_sends_a_listed_model(endpoint, monkeypatch):
    pytest.importorskip("openai", reason="the accounts example uses the sdk test extra")
    (host, port), _, listed, sent = endpoint
    _run_accounts_example(host, port, monkeypatch)
    assert sent == listed


class Backend:
    """A model server whose model list can be slow, misshapen or behind a key; generation needs none."""

    def __init__(self):
        self.listing = {"data": [{"id": f"catalogue/model-{uuid4().hex}"}]}
        self.delay = self.pause = 0.0
        # What comes in pieces when there is a pause: "list" or "reply", or the "head" of one.
        self.paused, self.step = "list", 2
        self.moved = ""
        self.key = ""
        self.sent, self.lists = [], []
        backend = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path != "/v1/models":
                    self.send_error(404)
                    return
                given = self.headers.get("Authorization")
                backend.lists.append(given)
                if backend.key and given != f"Bearer {backend.key}":
                    self.send_error(401)
                    return
                if backend.moved:
                    self.send_response(302)
                    self.send_header("Location", backend.moved)
                    self.end_headers()
                    return
                time.sleep(backend.delay)
                backend.write(self.wfile, "list", json.dumps(backend.listing).encode())

            def do_POST(self):
                asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                backend.sent.append(asked.get("model"))
                # What the assistant reads: a passage's number, and yes to the check of that passage.
                text = "yes [1]" if "PASSAGE [1]" in str(asked["messages"]) else "1"
                if asked.get("stream"):
                    event = json.dumps({"choices": [{"delta": {"content": text}}]})
                    body = f"data: {event}\n\ndata: [DONE]\n\n".encode()
                else:
                    choice = {"message": {"content": text}, "finish_reason": "stop"}
                    body = json.dumps({"choices": [choice]}).encode()
                backend.write(self.wfile, "reply", body)

            def log_message(self, *args):
                pass

            def handle(self):
                with suppress(ConnectionError):  # the client stopped waiting
                    super().handle()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"

    def secure(self, folder):
        """Serve over TLS from now on, with a certificate for localhost; returns the file of who signed it."""
        signer, certificate, key = make_certificates(folder, "localhost")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        self.server.socket = context.wrap_socket(self.server.socket, server_side=True)
        self.url = f"https://localhost:{self.server.server_port}"
        (folder / "signer.pem").write_text(signer)
        return str(folder / "signer.pem")

    def write(self, out, name, body):
        """Answer with a body; a paused part comes in pieces, so that no single read of it is slow."""
        head = f"HTTP/1.0 200 OK\r\nContent-Length: {len(body)}\r\n\r\n".encode()
        for part, data in ((f"{name} head", head), (name, body)):
            paused = self.pause and part == self.paused
            step = self.step if paused else len(data)
            for at in range(0, len(data), step):
                out.write(data[at : at + step])
                time.sleep(self.pause if paused else 0)

    @property
    def listed(self):
        return self.listing["data"][0]["id"]


@contextmanager
def _serving():
    made = Backend()
    thread = threading.Thread(target=made.server.serve_forever)
    thread.start()
    yield made
    made.server.shutdown()
    thread.join()
    made.server.server_close()


@pytest.fixture
def backend():
    with _serving() as made:
        yield made


@pytest.fixture
def elsewhere():
    with _serving() as made:
        yield made


NAMELESS = ([None], [{}], [{"id": None}], [{"id": ""}])


@pytest.fixture
def assistant(backend, monkeypatch, tmp_path):
    """The site assistant without a named model; gives its module and a function that asks it."""
    monkeypatch.syspath_prepend(str(ROOT / "scripts" / "site_assistant"))
    import service

    pages = (("Install", "Install Ragon today."), ("Models", "The sizes."), ("Voice", "Speech."))
    index = service.SiteIndex([service.Passage(title, "/docs/", text) for title, text in pages])
    model = service.ModelServer(f"{backend.url}/v1", "", "http://127.0.0.1:1", "")
    server = service.AssistantServer(0, service.Assistant(index, model, tmp_path / "leads"))
    thread = threading.Thread(target=server.serve_forever)
    thread.start()

    def ask(lang="en"):
        own = f"http://127.0.0.1:{server.server_port}"
        answer = requests.post(
            f"{own}/assist/ask",
            json={"question": "install Ragon zebra", "lang": lang},
            headers={"Origin": own},
            timeout=30,
        )
        return [json.loads(line[6:]) for line in answer.text.split("\n\n") if line]

    yield service, ask
    server.shutdown()
    thread.join()
    server.server_close()


def test_the_assistant_asks_a_slow_model_list_once_for_each_answer(backend, assistant, monkeypatch):
    service, ask = assistant
    waits = []
    opener = service.urllib.request.OpenerDirector
    plain = opener.open

    def recorded(self, request, data=None, timeout=None):
        waits.append(timeout)
        return plain(self, request, data, timeout)

    monkeypatch.setattr(opener, "open", recorded)
    backend.delay = 2.2
    events = ask("de")
    assert events[-1]["type"] == "done" and "unknown" not in events[-1]
    assert len(backend.sent) > 1 and set(backend.sent) == {backend.listed}
    assert len(backend.lists) == 1
    # The list and the first reply share the time of one call: the panel gives up on a longer silence.
    assert waits[1] <= service.CALL_SECONDS - backend.delay

    backend.delay, backend.sent = 0.0, []
    backend.listing = {"data": [{"id": "catalogue/changed"}]}
    ask()
    assert set(backend.sent) == {"catalogue/changed"} and len(backend.lists) == 2


def test_the_assistant_gives_up_on_a_model_list_that_comes_in_small_pieces(
    backend, assistant, monkeypatch
):
    service, ask = assistant
    monkeypatch.setattr(service, "CALL_SECONDS", 0.5)
    backend.pause = 0.1
    events = ask()
    assert backend.sent == []
    assert events[-1]["type"] == "done" and events[-1]["unknown"]


@pytest.mark.parametrize("scheme", ["http", "https"])
@pytest.mark.parametrize("paused", ["list head", "list", "reply head", "reply"])
def test_the_assistant_ends_at_its_deadline_when_an_answer_comes_in_pieces(
    backend, assistant, paused, scheme, monkeypatch, tmp_path
):
    service, _ = assistant
    if scheme == "https":
        monkeypatch.setenv("SSL_CERT_FILE", backend.secure(tmp_path))
    model = service.ModelServer(f"{backend.url}/v1", "", "", "")
    # Each piece is in time by itself; the second one after the first is not.
    backend.paused, backend.step, backend.pause = paused, 16, 1.4
    in_list = paused.startswith("list")
    # What the list takes comes off the time of the reply.
    backend.delay = 0.0 if in_list else 0.5
    started = time.monotonic()
    with pytest.raises(TimeoutError):
        model.complete("system", "question", 5, 2.0)
    assert 1.9 < time.monotonic() - started < 2.4
    assert backend.sent == ([] if in_list else [backend.listed])


def test_the_assistant_ends_at_its_deadline_when_a_handshake_stalls(assistant, monkeypatch):
    service, _ = assistant
    connect = socket.create_connection

    def slowly(*args, **options):
        time.sleep(0.8)
        return connect(*args, **options)

    with socket.create_server(("127.0.0.1", 0)) as silent:
        model = service.ModelServer(f"https://127.0.0.1:{silent.getsockname()[1]}/v1", "", "", "")
        monkeypatch.setattr(socket, "create_connection", slowly)
        started = time.monotonic()
        with pytest.raises(OSError, match="timed out"):
            model.complete("system", "question", 5, 2.0)
    assert 1.9 < time.monotonic() - started < 2.4


@pytest.mark.parametrize("wrong", ["signer", "name"])
def test_the_assistant_refuses_a_wrong_certificate(
    backend, assistant, wrong, monkeypatch, tmp_path
):
    service, _ = assistant
    signer = backend.secure(tmp_path)
    if wrong == "name":
        monkeypatch.setenv("SSL_CERT_FILE", signer)
        backend.url = backend.url.replace("localhost", "127.0.0.1")
    model = service.ModelServer(f"{backend.url}/v1", "", "", "")
    with pytest.raises(service.urllib.error.URLError) as refused:
        model.complete("system", "question", 5, 5.0)
    assert isinstance(refused.value.reason, ssl.SSLCertVerificationError)
    assert backend.lists == backend.sent == []


def test_the_assistant_sends_no_generation_when_no_time_is_left(backend, assistant):
    service, _ = assistant
    model = service.ModelServer(f"{backend.url}/v1", backend.listed, "", "")
    with pytest.raises(TimeoutError):
        model.complete("system", "question", 5, 0.0)
    assert backend.sent == []


def test_the_assistant_says_so_when_the_model_server_is_gone(assistant, monkeypatch):
    service, ask = assistant
    served = service.ModelServer.served

    def gone(self, left):
        self.url = "http://127.0.0.1:1/v1"
        return served(self, left)

    monkeypatch.setattr(service.ModelServer, "served", gone)
    assert ask()[-1] == {"type": "error"}


def test_the_assistant_ends_its_stream_when_the_list_names_no_model(backend, assistant, capfd):
    _, ask = assistant
    for entries in NAMELESS:
        backend.listing = {"data": entries}
        assert ask()[-1] == {"type": "error"}, entries
    assert backend.sent == []
    assert "lists no model" in capfd.readouterr().err


def test_the_assistant_names_a_refused_model_list(backend, assistant, capfd):
    _, ask = assistant
    backend.key = "list-key"
    assert ask()[-1] == {"type": "error"}
    said = capfd.readouterr().err
    assert "wants a key for its model list" in said and "zebra" not in said
    assert backend.sent == []


def _inspect(backend, monkeypatch, capsys, key=""):
    """Run `main-model inspect` against the backend; give what it printed, on one line."""
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", backend.url)
    if key:
        path = Path("~/.config/dreamference/service-key").expanduser()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(key, encoding="utf-8")
        path.chmod(0o600)
    absent = requests.Response()
    absent.status_code = 404
    monkeypatch.setattr(requests, "get", lambda *args, **kwargs: absent)
    monkeypatch.setattr(
        "subprocess.run", lambda command, **kwargs: CompletedProcess(command, 1, "", "")
    )
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["main-model", "inspect"])
    return " ".join(capsys.readouterr().out.split())


def test_inspect_reads_the_model_list_with_the_node_key(backend, monkeypatch, capsys):
    backend.key = "sk-ragon-example"
    _inspect(backend, monkeypatch, capsys, key=backend.key)
    assert set(backend.lists) == {f"Bearer {backend.key}"}
    assert set(backend.sent) == {backend.listed}


def test_inspect_says_why_it_probes_nothing(backend, monkeypatch, capsys):
    backend.key = "list-key"
    out = _inspect(backend, monkeypatch, capsys)
    assert "wants a key for its model list" in out and "lists no model" not in out
    backend.key = ""
    for entries in NAMELESS:
        backend.listing = {"data": entries}
        assert "lists no model" in _inspect(backend, monkeypatch, capsys), entries
    assert backend.sent == []


def test_inspect_does_not_follow_a_moved_model_list(backend, elsewhere, monkeypatch, capsys):
    backend.key = "sk-ragon-example"
    backend.moved = f"{elsewhere.url}/v1/models"
    out = _inspect(backend, monkeypatch, capsys, key=backend.key)
    assert backend.lists == [f"Bearer {backend.key}"]
    assert elsewhere.lists == [] and elsewhere.sent == [] and backend.sent == []
    assert "does not answer with a model list" in out


def _engine(backend, key=""):
    port = backend.server.server_port
    return ForwardNode("primary", "127.0.0.1", port, None, local=True, engine_key=key)


def test_the_direct_self_test_sends_nothing_without_a_listed_name(backend):
    for entries in NAMELESS:
        backend.listing = {"data": entries}
        with pytest.raises(ValueError, match="lists no model"):
            NodeSelfTest().generation(_engine(backend), floor=None, limit=3)
        assert backend.sent == [], entries


def test_the_direct_self_test_sends_a_given_name_as_given(backend):
    assert NodeSelfTest().generation(_engine(backend), None, "self-test", 3) > 0
    assert backend.sent == ["self-test"] and backend.lists == []


def test_the_direct_self_test_reads_the_list_with_the_engine_key(backend):
    backend.key = "engine-key"
    assert NodeSelfTest().generation(_engine(backend, backend.key), floor=None, limit=3) > 0
    assert backend.sent == [backend.listed]


def test_the_direct_self_test_names_a_refused_model_list(backend):
    backend.key = "engine-key"
    with pytest.raises(ValueError, match="wants a key for its model list"):
        NodeSelfTest().generation(_engine(backend), floor=None, limit=3)
    assert backend.sent == []


def test_the_direct_self_test_says_that_the_engine_is_gone():
    engine = ForwardNode("primary", "127.0.0.1", 1, None, local=True)
    with pytest.raises(NodeFailedError):
        NodeSelfTest().generation(engine, floor=None, limit=3)


def test_the_signal_probe_names_a_refused_model_list(backend, capsys):
    backend.key = "list-key"
    assert signal_latency_probe.main([backend.url, "--workers", "0"]) == 1
    said = capsys.readouterr().err
    assert "wants a key for its model list" in said and "lists no model" not in said
    assert backend.sent == []


def test_accounts_sdk_example_says_that_no_model_is_listed(endpoint, monkeypatch):
    pytest.importorskip("openai", reason="the accounts example uses the sdk test extra")
    (host, port), catalogue, _, sent = endpoint
    catalogue["data"] = []
    with pytest.raises(SystemExit, match="no model"):
        _run_accounts_example(host, port, monkeypatch)
    assert sent == []
