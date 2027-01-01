"""Night Shift's Best-of-N judge talks to the real Model Gate in front of the real accounts service.

The audit (surfaces with no end-to-end test): `server_judge` was only tried against an
unauthenticated fake. Here the model server is the real `ModelGateService` with credentials
enforced, behind it a JSON engine that answers `/v1/models` and `/v1/chat/completions`, and the
node's service key is provisioned by the real accounts store like on a node. Only the engine is
a stand-in (it is the model).
"""

import asyncio
import json
import threading
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest
from test_model_gate import stop_gate

from dreamference.night_shift import ChooserCandidate, NightShiftChooser
from dreamference.node.service_key import KEY_VARIABLE, ServiceKey
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ANSWER = "A fixes it, B does not.\nRATING_A: 9\nRATING_B: 2"


class JsonEngine(BaseHTTPRequestHandler):
    """The model: lists one model and rates solution A above B."""

    protocol_version = "HTTP/1.1"
    paths: list = []  # noqa: RUF012

    def log_message(self, *args):
        pass

    def reply(self, payload):
        body = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        JsonEngine.paths.append(self.path)
        self.reply({"data": [{"id": "m1"}]})

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        JsonEngine.paths.append(self.path)
        self.reply({"choices": [{"message": {"content": ANSWER}}]})


@contextmanager
def authenticated_gate(tmp_path, upstream, *, node_id=None):
    """Run the real gate and account store in front of a supplied loopback model."""
    from dreamference.accounts import AccountsService, AccountsStore

    store = AccountsStore(tmp_path / "a" / "accounts.db", primary_name="box", audit_sink=[].append)
    with AccountsService.server(AccountsService.build(store), port=0) as accounts:
        state = tmp_path / "gate"
        state.mkdir()
        (state / "auth.json").write_text(json.dumps({"enforce": True}), encoding="utf-8")
        tls = None
        fingerprint = None
        if node_id:
            tls = ModelGateTls.ensure(state / "tls", ["127.0.0.1"])
            fingerprint = ModelGateTls.fingerprint((tls / "ca.pem").read_bytes())
            identity = {
                "node_id": node_id,
                "primary_id": node_id,
                "name": store.primary_name,
                "primary_name": store.primary_name,
                "issuer": AccountsService.issuer(store.primary_name),
                "accounts": True,
            }
            (state / "node.json").write_text(json.dumps(identity), encoding="utf-8")
        loop = asyncio.new_event_loop()
        service = ModelGateService(
            ("127.0.0.1", 0),
            upstream,
            str(state),
            accounts=("127.0.0.1", accounts.server_address[1]),
            tls_dir=str(tls) if tls else None,
        )
        port = loop.run_until_complete(service.start())
        gate_thread = threading.Thread(target=loop.run_forever, daemon=True)
        gate_thread.start()
        accounts_thread = threading.Thread(target=accounts.serve_forever, daemon=True)
        accounts_thread.start()
        try:
            yield {
                "url": f"http://127.0.0.1:{port}",
                "state": state,
                "service": service,
                "store": store,
                "fingerprint": fingerprint,
            }
        finally:
            try:
                stop_gate(loop, gate_thread, service)
            finally:
                accounts.shutdown()
                accounts_thread.join()


@pytest.fixture
def gate(tmp_path, monkeypatch):
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: None))
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.delenv(KEY_VARIABLE, raising=False)
    JsonEngine.paths = []
    with ThreadingHTTPServer(("127.0.0.1", 0), JsonEngine) as engine:
        thread = threading.Thread(target=engine.serve_forever, daemon=True)
        thread.start()
        try:
            with authenticated_gate(tmp_path, engine.server_address) as live:
                assert ServiceKey.provision(live["store"], "node-test-1")
                yield live
        finally:
            engine.shutdown()
            thread.join()


def judge(gate_url):
    log: list = []
    compare = NightShiftChooser.server_judge(gate_url, "fix the bug", seed=1, log=log)
    rated = compare(ChooserCandidate("a", "patch A", []), ChooserCandidate("b", "patch B", []))
    return rated, log


def test_the_judge_reads_ratings_from_the_gate_when_credentials_are_not_enforced(gate):
    (gate["state"] / "auth.json").write_text(json.dumps({"enforce": False}))
    gate["service"].auth.cache.clear()
    rated, log = judge(gate["url"])
    assert rated == (9.0, 2.0), log
    assert "/v1/chat/completions" in JsonEngine.paths


def test_the_judge_is_not_refused_by_a_gate_that_enforces_credentials(gate):
    rated, log = judge(gate["url"])
    assert rated == (9.0, 2.0), log
    assert "/v1/chat/completions" in JsonEngine.paths
