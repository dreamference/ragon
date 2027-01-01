"""`runs/4876.py` passes on a node whose three services answer, and on no other (#4876).

The node is a stand-in: an HTTPS server with an authority of its own, and a `ragon-admin` that
prints the set-up lines the real one prints for a new key.
"""

import http.server
import io
import json
import os
import ssl
import subprocess
import sys
import threading
import wave
from pathlib import Path

import pytest
from enterprise_certificates import make_certificates

from dreamference.accounts.accounts_admin import AccountsAdmin
from dreamference.node.cluster_door_setup import ClusterDoorSetup
from dreamference.vllm_server.model_gate_service import CA_PATH

pytest.importorskip("openai")
pytestmark = pytest.mark.skipif(
    os.name == "nt", reason="the stand-in ragon-admin is a shell script"
)
RUN = Path(__file__).resolve().parents[1] / "runs" / "4876.py"
KEY = "sk-ragon-stand-in"
MODELS = {
    "/v1/audio/speech": "speaches-ai/Kokoro-82M-v1.0-ONNX",
    "/v1/embeddings": "Snowflake/snowflake-arctic-embed-m-v2.0",
    "/v1/audio/transcriptions": "Systran/faster-whisper-small",
}
CONFIG = '[features]\nclaude_api = false\nother = true\n\n[ui]\nname = "kept"\n'


def spoken(seconds=4):
    out = io.BytesIO()
    with wave.open(out, "wb") as sound:
        sound.setnchannels(1)
        sound.setsampwidth(2)
        sound.setframerate(16000)
        sound.writeframes(bytes(32000 * seconds))
    return out.getvalue()


def vector(*start):
    return list(start) + [0.0] * (768 - len(start))


class StandIn:
    """A node that answers right, until a test changes `answers`, `models` or `keys`."""

    def __init__(self, folder, monkeypatch):
        vectors = [vector(1.0), vector(0.8, 0.6), vector(0.0, 1.0)]
        embedded = [
            {"object": "embedding", "index": i, "embedding": v} for i, v in enumerate(vectors)
        ]
        heard = "Hello from this node. The three services answer behind one address."
        self.answers = {
            "/v1/audio/speech": (200, spoken()),
            "/v1/embeddings": (200, {"object": "list", "model": "m", "data": embedded}),
            "/v1/audio/transcriptions": (200, {"text": heard}),
        }
        self.models = dict(MODELS)
        self.checks_keys = True
        self.home = folder / "home"
        self.config = self.home / ".config" / "dreamference" / "config.toml"
        self.config.parent.mkdir(parents=True)
        self.config.write_text(CONFIG, encoding="utf-8")
        self.calls = folder / "calls"
        authority, certificate, key = make_certificates(folder, "localhost")
        self.authority = authority.encode()
        node = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.say(200 if self.path == CA_PATH else 404, node.authority)

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                if node.checks_keys and self.headers["Authorization"] != f"Bearer {KEY}":
                    return self.say(401, {"error": {"message": "wrong key"}})
                return self.say(*node.answers[self.path])

            def say(self, status, value):
                body = value if isinstance(value, bytes) else json.dumps(value).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                if not isinstance(value, bytes):
                    self.send_header("Content-Type", "application/json")
                if status == 200 and self.path in node.models:
                    self.send_header("ragon-served-model", node.models[self.path])
                if status == 503:
                    self.send_header("x-should-retry", "false")
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        self.server.socket = context.wrap_socket(self.server.socket, server_side=True)
        threading.Thread(target=self.server.serve_forever, args=(0.01,), daemon=True).start()
        url = f"https://localhost:{self.server.server_address[1]}"
        monkeypatch.setattr(ClusterDoorSetup, "client_address", lambda: (url, None))
        monkeypatch.setattr(ClusterDoorSetup, "client_authority", lambda _: self.authority)
        (folder / "lines").write_text(AccountsAdmin._snippets(KEY), encoding="utf-8")
        self.admin = folder / "ragon-admin"
        self.admin.write_text(
            f'#!/bin/sh\necho "$*" >> "{self.calls}"\n'
            f'case "$*" in\n"server start") cat "{self.config}" >> "{self.calls}" ;;\n'
            f'"node user key "*) cat "{folder}/lines" ;;\nesac\n',
            encoding="utf-8",
        )
        self.admin.chmod(0o755)
        self.work = folder / "work"
        self.work.mkdir()

    def run(self):
        ran = subprocess.run(
            [sys.executable, str(RUN), "--admin", self.admin, "--work", self.work, "--ready", "0"],
            env={"HOME": str(self.home), "PATH": os.environ["PATH"]},
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert KEY not in ran.stdout + ran.stderr
        # Whatever came out, the node is as it was.
        assert self.config.read_text(encoding="utf-8") == CONFIG
        verbs = [
            c.split()[2] for c in self.calls.read_text().splitlines() if c.startswith("node user")
        ]
        assert verbs == ["add", "key", "remove"]
        return ran.returncode, ran.stdout


@pytest.fixture
def node(tmp_path, monkeypatch):
    standing = StandIn(tmp_path, monkeypatch)
    yield standing
    standing.server.shutdown()
    standing.server.server_close()


def test_a_node_whose_services_answer_passes(node):
    code, said = node.run()
    assert (code, said.count("ok: "), "RED" in said) == (0, 7, False), said
    started = node.calls.read_text()
    assert "claude_api = true" in started and "claude_api = false" not in started
    assert 'other = true\n\n[ui]\nname = "kept"' in started


@pytest.mark.parametrize("path", ["/v1/embeddings", "/v1/audio/speech"])
def test_a_platform_without_the_service_fails_and_is_named(node, path):
    sentence = "Ragon has no such service for macOS nodes yet."
    node.answers[path] = (503, {"error": {"message": sentence, "code": "service_unavailable"}})
    code, said = node.run()
    assert code == 1 and sentence in said, said


@pytest.mark.parametrize("path", MODELS)
def test_an_answer_of_another_model_fails(node, path):
    node.models[path] = "another/model"
    code, said = node.run()
    assert code == 1 and "another/model" in said, said


@pytest.mark.parametrize(
    ("path", "answer"),
    [
        ("/v1/audio/speech", spoken(1)),
        ("/v1/audio/speech", b"no sound"),
        ("/v1/audio/transcriptions", {"text": "something else"}),
        (
            "/v1/embeddings",
            {"object": "list", "model": "m", "data": [{"index": 0, "embedding": vector(1.0)}] * 3},
        ),
    ],
)
def test_a_wrong_answer_fails(node, path, answer):
    node.answers[path] = (200, answer)
    code, said = node.run()
    assert code == 1 and said.count("RED: ") >= 1, said


def test_a_node_that_takes_any_key_fails(node):
    node.checks_keys = False
    code, said = node.run()
    assert (code, said.count("a wrong key was served")) == (1, 3), said


def test_another_authority_than_the_printed_one_is_not_trusted(node):
    node.authority += b"\n"
    code, said = node.run()
    assert code == 1 and "another authority" in said, said
