"""Sign-in, the air gap and per-key usage on the Messages route (RAGON_CLAUDE_API §8, row CA8).

The gate and the accounts service are the real ones; the engine is recorded, and a connection from
another machine is one whose address the test names.
"""

import asyncio
import http.client
import json
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from types import SimpleNamespace

import pytest
from conftest import only_its_user_reads

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, chunks, completion
from test_model_gate_claude import ASK, Gate

from dreamference.accounts import AccountsService, AccountsStore, accounts_service
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.config.dreamference_config import DreamferenceConfig
from dreamference.vllm_server import model_gate, model_gate_key_usage
from dreamference.vllm_server import model_gate_claude_access as access
from dreamference.vllm_server.model_gate_claude_access import ModelGateClaudeAccess as Access
from dreamference.vllm_server.model_gate_key_meter import ModelGateKeyMeter as Meter
from dreamference.vllm_server.model_gate_key_usage import ModelGateKeyUsage as Usage
from dreamference.vllm_server.model_gate_service import ModelGateService

OLD = {"anthropic-version": "2023-06-01"}  # and no credential
PASSWORD = "correct horse battery"
CHAT = {"model": MODEL, "messages": [{"role": "user", "content": "ping"}]}
OVERLAY = "100.64.0.1"
LAN = "192.168.50.105"
# The kernel's tables on a machine with a card on 192.168.50.0/24 and an overlay on 100.64.0.0/10.
ROUTES = """Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
eth0\t00000000\t0132A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
eth0\t0032A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
eth0\t0000000A\t0132A8C0\t0003\t0\t0\t100\t000000FF\t0\t0\t0
wt0\t00004064\t00000000\t0001\t0\t0\t0\t0000C0FF\t0\t0\t0
"""
ZERO = "0" * 32
ROUTES_6 = f"""{"20010db8" + "0" * 24} 40 {ZERO} 00 {ZERO} 00000100 00000001 00000000 00000001 eth0
{"fd000000" + "0" * 24} 40 {ZERO} 00 {ZERO} 00000100 00000001 00000000 00000001 wt0
{ZERO} 00 {ZERO} 00 {"fe80" + "0" * 27 + "1"} 00000400 00000001 00000000 00000003 eth0
"""


class Node(Gate):
    """A gate with an accounts service, which tells the node's level, and named peers."""

    def __init__(self, monkeypatch, switched_on=True):
        self.kept = tempfile.TemporaryDirectory(
            ignore_cleanup_errors=True
        )  # Windows: databases stay open
        folder = Path(self.kept.name)
        super().__init__(folder / "gate", switched_on)
        (self.state / "runtime").mkdir()
        self.store = AccountsStore(folder / "accounts.db", primary_name="box", audit_sink=id)
        self.accounts = AccountsService.server(AccountsService.build(self.store), port=0)
        threading.Thread(target=self.accounts.serve_forever, daemon=True).start()
        # Every part of the gate that asks for accounts, so that no test reaches this machine's own.
        for part in (self.service, self.service.auth, self.service.control):
            part.accounts = ("127.0.0.1", self.accounts.server_address[1])
        self.user = self.store.create_user("t-alice", PASSWORD)
        self.level = "off"
        self.asked = 0
        monkeypatch.setattr(
            DreamferenceConfig, "resolve_airgapped_level", classmethod(lambda cls: self.tell())
        )
        monkeypatch.setattr(model_gate, "GATE_DIR", self.state)
        monkeypatch.setattr(model_gate_key_usage, "SAVE_AFTER_S", 0.01)
        monkeypatch.setattr(
            ModelGateService, "log", classmethod(lambda cls, line: self.lines.append(line))
        )
        self.tables(monkeypatch, folder)
        self.peer = None
        self.https = False  # whether a named peer's connection has TLS
        told = asyncio.StreamWriter.get_extra_info

        def peername(writer, name, default=None):
            if self.peer is not None and name == "peername":
                return self.peer, 4242
            if self.https and name == "ssl_object":
                return self
            return told(writer, name, default)

        monkeypatch.setattr(asyncio.StreamWriter, "get_extra_info", peername)

    @classmethod
    def tables(cls, monkeypatch, folder):
        (folder / "route").write_text(ROUTES, encoding="ascii")
        (folder / "route6").write_text(ROUTES_6, encoding="ascii")
        for name, kind in (("eth0", "1"), ("wt0", "65534")):
            (folder / "cards" / name).mkdir(parents=True)
            (folder / "cards" / name / "type").write_text(f"{kind}\n", encoding="ascii")
        monkeypatch.setattr(access, "ROUTES", folder / "route")
        monkeypatch.setattr(access, "ROUTES_6", folder / "route6")
        monkeypatch.setattr(access, "CARDS", folder / "cards")

    def tell(self):
        self.asked += 1
        return self.level

    def key(self, name="work"):
        """A new API key, and its reference in the account store."""
        key = self.store.mint_key("t-alice", name)
        return key, self.store.key_references(self.user["user_id"])[name]

    def enforce(self):
        (self.state / "auth.json").write_text(json.dumps({"enforce": True}), encoding="utf-8")

    def used(self, reference, requests=0):
        """What is written of a key's use today, once no write is due.

        A request is counted just after its answer, so a caller that made several names them.
        """
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            counts = self.service.key_usage
            if counts is not None and counts.saving is not None and counts.saving.done():
                rows = Usage.of_node().get(reference)
                if not requests or (rows and rows[-1]["requests"] >= requests):
                    break
            time.sleep(0.01)
        rows = Usage.of_node().get(reference)
        return rows and tuple(rows[-1][name] for name in model_gate_key_usage.COUNTS)

    def stop_accounts(self):
        self.accounts.shutdown()
        self.accounts.server_close()
        self.accounts = SimpleNamespace(shutdown=int, server_close=int)  # to be ended again

    def close(self):
        if self.service.key_usage is not None:
            asyncio.run_coroutine_threadsafe(self.service.key_usage.close(), self.loop).result(10)
        self.stop()
        self.accounts.shutdown()
        self.accounts.server_close()
        self.kept.cleanup()


@pytest.fixture
def node(monkeypatch):
    running = Node(monkeypatch)
    yield running
    running.close()


def refusal(answer, status, kind):
    """The sentence of a refusal, which has the API's shape."""
    got, headers, body = answer
    assert (got, body["type"], body["error"]["type"]) == (status, "error", kind), body
    assert body["request_id"] == headers["request-id"]
    return body["error"]["message"]


# -- the acceptance: a request without or with a revoked key is refused ----------------------------


@pytest.mark.parametrize("header", ["x-api-key", "Authorization", "api-key"])
def test_a_key_is_taken_in_each_header_and_refused_once_revoked(node, header):
    node.enforce()
    key, _ = node.key()
    carried = {**OLD, header: f"Bearer {key}" if header == "Authorization" else key}
    assert node.ask(carried)[0] == 200
    assert any(line.startswith("request user=t-alice") for line in node.lines)
    node.store.revoke_key("t-alice", "work")
    node.service.auth.cache.clear()  # An answer is kept for a minute (AUTH §7).
    before = len(node.engine.generated)
    assert "Incorrect API key" in refusal(node.ask(carried), 401, "authentication_error")
    assert len(node.engine.generated) == before
    assert key not in "".join(node.lines)


def test_an_access_token_is_taken_as_a_bearer_and_as_the_key(node):
    node.enforce()
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    asked = {"username": "t-bob", "password": PASSWORD, "client_id": "c"}
    client.request("POST", "/ragon/v1/users", json.dumps(asked))
    token = json.loads(client.getresponse().read())["access_token"]
    client.close()
    for carried in ({"Authorization": f"Bearer {token}"}, {"x-api-key": token}):
        assert node.ask({**OLD, **carried})[0] == 200
    assert node.service.key_usage is None  # A token is no key.


@pytest.mark.parametrize("enforced", [False, True])
def test_no_credential_and_a_wrong_one_are_refused(node, enforced):
    if enforced:
        node.enforce()
    assert "Sign in" in refusal(node.ask(OLD), 401, "authentication_error")
    wrong = {**OLD, "x-api-key": "sk-ragon-wrong"}
    refusal(node.ask(wrong), 401, "authentication_error")
    refusal(node.ask({**wrong, "Authorization": "Basic x"}), 401, "authentication_error")
    assert node.engine.generated == []
    # The list is open, and the grace of the chat route for older clients is what it was.
    assert node.call("GET", "/v1/models", headers=OLD)[0] == 200
    status = node.call("POST", "/v1/chat/completions", CHAT)[0]
    assert status == (401 if enforced else 200)


def test_accounts_that_do_not_answer_are_a_reason_to_try_again(node):
    node.stop_accounts()
    answer = node.ask({**OLD, "x-api-key": "sk-ragon-any"})
    refusal(answer, 529, "overloaded_error")
    assert int(answer[1]["retry-after"]) > 0


@pytest.mark.parametrize("certificate", [None, object()])
def test_a_key_does_not_cross_the_network_in_the_clear(node, certificate):
    key, _ = node.key()
    node.service.tls_context = certificate  # None: a gate that could not load its own
    node.peer = LAN
    for carried in ({"x-api-key": key}, {"Authorization": f"Bearer {key}"}):
        assert "https" in refusal(node.ask({**OLD, **carried}), 403, "permission_error")
    assert node.engine.generated == []
    # Without one the open list is served, and counted, as on the other routes.
    assert node.call("GET", "/v1/models", headers=OLD)[0] == 200
    assert sum(node.service.plain_counts.values()) == (certificate is not None)
    node.peer = None
    assert node.ask({**OLD, "x-api-key": key})[0] == 200


# -- the air gap -----------------------------------------------------------------------------------


@pytest.mark.parametrize("path", ["/v1/messages", "/v1/models"])
def test_with_the_air_gap_on_the_overlay_is_refused_and_the_local_network_served(node, path):
    key, _ = node.key()
    node.https = True
    method, body = ("POST", ASK) if path == "/v1/messages" else ("GET", None)
    headers = {**OLD, "x-api-key": key}
    node.level = "on"
    for local in (None, LAN, f"::ffff:{LAN}", "2001:db8::7"):
        node.peer = local
        assert node.call(method, path, body, headers)[0] == 200
    assert node.asked == 0  # The level is not asked for when it makes no difference.
    before = len(node.engine.generated)
    for remote in (OVERLAY, "fd00::7", "10.0.0.7", "203.0.113.1", ""):
        node.peer = remote
        answer = node.call(method, path, body, headers)
        assert refusal(answer, 403, "permission_error") == access.AIRGAPPED
        assert MODEL not in str(answer[1]) and "ragon-served-model" not in answer[1]
    assert len(node.engine.generated) == before
    # The level is read for every request: nothing is restarted when it changes.
    node.level = "off"
    node.peer = OVERLAY
    assert node.call(method, path, body, headers)[0] == 200


def test_a_level_that_cannot_be_read_counts_as_on(node):
    key, _ = node.key()
    headers = {**OLD, "x-api-key": key}
    node.peer, node.https = OVERLAY, True
    for level in (None, "", 1, "OFF"):
        node.level = level
        assert refusal(node.ask(headers), 403, "permission_error") == access.UNKNOWN
    node.level = "off"
    assert node.ask(headers)[0] == 200
    node.stop_accounts()
    assert refusal(node.ask(headers), 403, "permission_error") == access.UNKNOWN
    node.peer = LAN
    assert node.ask(headers)[0] == 200


def test_the_level_is_for_the_node_itself(node):
    status, _, body = node.call("GET", access.LEVEL_PATH)
    assert (status, body) == (404, {"error": {"message": "no route"}})  # the engine's answer
    assert accounts_service.LEVEL_PATH == access.LEVEL_PATH and node.asked == 0

    # A secondary tells its own level and never asks its primary.
    def ask(*_):
        raise AssertionError("asked the primary")

    secondary = AccountsService.server(AccountsSecondary("http://127.0.0.1:1", transport=ask), 0)
    threading.Thread(target=secondary.serve_forever, daemon=True).start()
    try:
        node.level = "on"
        for port in (secondary.server_address[1], node.accounts.server_address[1]):
            url = f"http://127.0.0.1:{port}{access.LEVEL_PATH}"
            with urllib.request.urlopen(url, timeout=10) as answer:
                assert json.loads(answer.read()) == {"level": "on"}
            with pytest.raises(urllib.error.HTTPError) as refused:
                urllib.request.urlopen(url, data=b"{}", timeout=10)
            assert refused.value.code == 405
    finally:
        secondary.shutdown()
        secondary.server_close()


def test_only_a_card_makes_a_network_local(monkeypatch, tmp_path):
    Node.tables(monkeypatch, tmp_path)
    assert sorted(map(str, Access.networks())) == ["192.168.50.0/24", "2001:db8::/64"]
    (tmp_path / "cards" / "eth0" / "tun_flags").write_text("0x1002", encoding="ascii")
    assert Access.networks() == []
    monkeypatch.setattr(access, "ROUTES", tmp_path / "none")
    monkeypatch.setattr(access, "ROUTES_6", tmp_path / "none")
    assert Access.is_local("127.0.0.1") and Access.is_local("::1") and not Access.is_local(LAN)


def test_the_web_server_which_the_public_page_goes_through_has_no_model_route():
    source = Path(__file__).parent.parent / "ragon-rs" / "web" / "src"
    routes = [
        route
        for path in source.rglob("*.rs")
        for route in re.findall(r"\.route\(\s*\"([^\"]*)", path.read_text(encoding="utf-8"))
    ]
    assert len(routes) > 20
    assert [route for route in routes if route.startswith("/v1")] == []


# -- what each key used ----------------------------------------------------------------------------


def test_requests_and_tokens_are_counted_for_the_key_that_asked(node):
    first, one = node.key("one")
    second, two = node.key("two")
    usage = {"prompt_tokens": 100, "completion_tokens": 20}
    node.engine.queue(completion(usage=usage))
    assert node.ask({**OLD, "x-api-key": first})[0] == 200
    assert node.used(one) == (1, 100, 20)
    # Streamed, and on the chat route: the same counts.
    node.engine.queue(chunks({"content": "a"}, usage=usage))
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    asked = json.dumps({**ASK, "stream": True})
    client.request("POST", "/v1/messages", asked, {**OLD, "Authorization": f"Bearer {first}"})
    assert b"message_stop" in client.getresponse().read()
    client.close()
    node.engine.queue(completion(usage=usage))
    bearer = {"Authorization": f"Bearer {first}"}
    assert node.call("POST", "/v1/chat/completions", CHAT, bearer)[0] == 200
    # The chat route counts once its connection is closed.
    assert node.used(one, 3) == (3, 300, 60)
    node.engine.queue(completion(usage={"prompt_tokens": 7, "completion_tokens": 1}))
    assert node.ask({**OLD, "x-api-key": second})[0] == 200
    assert (node.used(two, 1), node.used(one)) == ((1, 7, 1), (3, 300, 60))
    # A refused request used nothing, and one without a key is nobody's.
    refusal(node.ask({**OLD, "x-api-key": first}, max_tokens=0), 400, "invalid_request_error")
    assert node.call("POST", "/v1/chat/completions", CHAT)[0] == 200
    assert node.used(one) == (3, 300, 60) and len(Usage.of_node()) == 2


def test_a_secondary_counts_for_the_key_its_primary_names(node):
    key, reference = node.key()
    primary = f"http://127.0.0.1:{node.accounts.server_address[1]}"

    def ask(method, url, headers, body):
        request = urllib.request.Request(url, data=body or None, method=method, headers=headers)
        with urllib.request.urlopen(request, timeout=10) as answer:
            return answer.status, json.loads(answer.read())

    secondary = AccountsSecondary(primary, transport=ask)
    status, _, told = secondary.userinfo({"authorization": f"Bearer {key}"})
    assert (status, told["name"], told["key_ref"]) == (200, "t-alice", reference)


def test_the_file_names_no_key_and_is_this_users_only(node):
    key, reference = node.key()
    assert node.ask({**OLD, "x-api-key": key})[0] == 200
    assert node.used(reference)[0] == 1
    path = node.state / "runtime" / model_gate_key_usage.FILE
    assert only_its_user_reads(path)
    text = path.read_text(encoding="utf-8")
    assert reference in text and key not in text and node.store._hash(key) not in text
    # The next gate goes on from it.
    assert Usage(str(node.state)).days == json.loads(text)["days"]


def test_a_person_reads_their_keys_use_and_the_admin_every_keys(node):
    from dreamference.admin.accounts import AdminAccounts

    key, reference = node.key()
    node.key("idle")
    assert node.ask({**OLD, "x-api-key": key})[0] == 200
    counts = node.used(reference)
    _, _, body = node.call(
        "GET", "/ragon/v1/users/me/keys", headers={"Authorization": f"Bearer {key}"}
    )
    rows = {row["name"]: row.get("usage") for row in body["keys"]}
    assert rows["idle"] is None
    (day,) = rows["work"]
    assert day == {
        "day": Usage.day(),
        **dict(zip(model_gate_key_usage.COUNTS, counts, strict=True)),
    }
    seen = AdminAccounts._regular_keys_rows(
        SimpleNamespace(_valid_pick=bool, _sanitize_key_name=str), node.store.db
    )
    assert {row["name"]: row.get("usage") for row in seen} == rows


def test_with_the_switch_off_nothing_is_counted_and_the_key_header_means_nothing(monkeypatch):
    node = Node(monkeypatch, switched_on=False)
    try:
        key, _ = node.key()
        bearer = {"Authorization": f"Bearer {key}"}
        assert node.call("POST", "/v1/chat/completions", CHAT, bearer)[0] == 200
        node.enforce()
        status, _, body = node.call("POST", "/v1/chat/completions", CHAT, {"x-api-key": key})
        assert (status, body["error"]["code"]) == (401, "invalid_api_key")
        node.peer, node.level = OVERLAY, "on"
        assert node.call("POST", "/v1/chat/completions", CHAT, bearer)[0] == 200
        assert (node.service.claude, node.service.key_usage, node.asked) == (None, None, 0)
        assert "usage" not in str(node.store.keys(node.user["user_id"]))
    finally:
        node.close()


# -- an answer without the engine's report ---------------------------------------------------------


STREAMED = {**CHAT, "stream": True}
RESPONSES = "/v1/responses"


def raw(node, path, asked, headers, until=None):
    """A streamed request's whole answer; with `until`, the client leaves once it has read that."""
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    client.request("POST", path, json.dumps(asked), headers)
    reply = client.getresponse()
    assert reply.status == 200
    text = b""
    while (until is None or until not in text) and (line := reply.readline()):
        text += line
    reply.close()
    client.close()
    return text


@pytest.mark.parametrize("options", [None, {}, {"include_usage": False}, {"include_usage": True}])
def test_a_stream_is_counted_and_reports_only_to_a_client_that_asked(node, options):
    key, reference = node.key()
    bearer = {"Authorization": f"Bearer {key}"}
    asked = STREAMED if options is None else {**STREAMED, "stream_options": options}
    parts = chunks({"content": "a"}, {"content": "b"})
    node.engine.queue(parts)
    text = raw(node, "/v1/chat/completions", asked, bearer)
    assert node.engine.generated[-1]["stream_options"]["include_usage"] is True
    shown = parts if options == {"include_usage": True} else parts[:-1]
    wanted = b"".join(b"data: %b\n\n" % json.dumps(part).encode() for part in shown)
    assert text == wanted + b"data: [DONE]\n\n"
    time.sleep(0.05)
    assert node.used(reference) == (1, 12, 3)
    # A request without a key goes to the engine as it is.
    raw(node, "/v1/chat/completions", asked, {})
    assert node.engine.generated[-1].get("stream_options") == options


def test_a_streams_refusal_reaches_the_client_whole(node):
    key, reference = node.key()
    refused = {"error": {"message": "too long"}}
    node.engine.queue(refused, 400)
    bearer = {"Authorization": f"Bearer {key}"}
    status, _, body = node.call("POST", "/v1/chat/completions", STREAMED, bearer)
    assert (status, body) == (400, refused)
    time.sleep(0.05)
    assert node.used(reference) == (1, 0, 0)  # The engine did no work.


@pytest.mark.parametrize("path", ["/v1/messages", "/v1/chat/completions", RESPONSES])
def test_what_was_generated_is_counted_when_the_client_leaves(node, path):
    key, reference = node.key()
    word = "hello " * 10
    pause = [0.02] * 300
    if path == RESPONSES:
        event = {"type": "response.output_text.delta", "delta": word, "sequence_number": 1}
        node.engine.server.play_responses = [event, *pause]
        asked = {"model": MODEL, "input": "ping " * 30, "stream": True}
    else:
        node.engine.queue([*chunks({"content": word})[:1], *pause, b": more\n\n" * 9])
        ask = {"role": "user", "content": "ping " * 30}
        asked = {**(ASK if path == "/v1/messages" else CHAT), "messages": [ask], "stream": True}
    raw(node, path, asked, {**OLD, "Authorization": f"Bearer {key}"}, until=b"hello")
    deadline = time.monotonic() + 10
    while node.service.key_usage is None and time.monotonic() < deadline:
        time.sleep(0.01)
    requests, read, written = node.used(reference)
    assert requests == 1 and 40 <= read <= 80 and written == 20  # 3 bytes a token


def test_an_answer_nobody_waited_for_is_counted_by_what_was_asked(node):
    key, reference = node.key()
    node.engine.queue(None, status=0)
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    client.request("POST", "/v1/messages", json.dumps(ASK), {**OLD, "x-api-key": key})
    while not node.engine.generated:
        time.sleep(0.01)
    client.close()
    assert node.engine.left.wait(10)
    while node.service.key_usage is None:
        time.sleep(0.01)
    requests, read, written = node.used(reference)
    assert (requests, written) == (1, 0) and read >= 1


def test_a_chunked_request_is_counted_too(node):
    key, reference = node.key()
    client = http.client.HTTPConnection("127.0.0.1", node.port, timeout=20)
    bearer = {"Authorization": f"Bearer {key}", "Content-Type": "application/json"}
    body = iter([json.dumps(STREAMED).encode()])
    client.request("POST", "/v1/chat/completions", body, bearer, encode_chunked=True)
    assert b"[DONE]" in client.getresponse().read()
    client.close()
    time.sleep(0.05)
    assert node.used(reference) == (1, 12, 3)


def test_a_meter_reads_lines_however_they_are_cut():
    parts = chunks(
        {"content": "a"},
        {"reasoning_content": "b" * 9},
        {"tool_calls": [{"function": {"arguments": "{}"}}]},
    )
    sent = b"".join(b"data: %b\n\n" % json.dumps(part).encode() for part in parts)
    sent += b"data: [1]\n\ndata: {\n\ndata: [DONE]"
    body = json.dumps(STREAMED).encode()
    whole = Meter("/v1/chat/completions", body)
    wanted = whole.feed(sent) + whole.rest()
    assert b"prompt_tokens" not in wanted and wanted.endswith(
        b"data: [1]\n\ndata: {\n\ndata: [DONE]"
    )
    for size in (1, 7, 100):
        meter = Meter("/v1/chat/completions", body)
        got = b"".join(meter.feed(sent[at : at + size]) for at in range(0, len(sent), size))
        assert got + meter.rest() == wanted
        assert (meter.usage, meter.pieces, meter.written) == (whole.usage, 3, 12)
    # What is no request, or one the engine will refuse, is left as it is.
    for odd in (
        b"",
        b"[]",
        b"[" * 100000,
        b'{"stream": 1}',
        b'{"stream": true, "stream_options": 3}',
    ):
        meter = Meter("/v1/chat/completions", odd)
        assert meter.body == odd and meter.feed(b"x\n") == b"x\n"
        assert meter.used(400, left=False) is None


# -- the file --------------------------------------------------------------------------------------


def test_a_write_that_fails_is_tried_again_and_said(monkeypatch, tmp_path):
    monkeypatch.setattr(model_gate_key_usage, "SAVE_AFTER_S", 0.01)
    key, lines = "a" * 32, []

    async def run():
        counts = Usage(str(tmp_path), lines.append)
        counts.add(key, {"input_tokens": 5, "output_tokens": 2})
        while len(lines) < 2:  # The folder is missing.
            await asyncio.sleep(0.01)
        (tmp_path / "runtime").mkdir()
        await counts.saving

    asyncio.run(asyncio.wait_for(run(), 20))
    assert Usage.read(tmp_path / "runtime" / model_gate_key_usage.FILE)[Usage.day()] == {
        key: {"requests": 1, "input_tokens": 5, "output_tokens": 2}
    }
    assert "FileNotFoundError" in lines[0] and key not in "".join(lines)


@pytest.mark.parametrize("can_write", [True, False])
def test_what_is_due_is_written_when_the_gate_stops(tmp_path, can_write):
    if can_write:
        (tmp_path / "runtime").mkdir()

    async def run():
        counts = Usage(str(tmp_path), lambda line: None)
        counts.add("a" * 32, None)
        await counts.close()
        assert counts.saving.done()

    asyncio.run(asyncio.wait_for(run(), 0.8))  # It does not wait out the usual second.
    assert (tmp_path / "runtime" / model_gate_key_usage.FILE).is_file() is can_write


def test_a_stopped_gate_process_writes_its_counts(tmp_path):
    """`docker stop` is a SIGTERM; the process then ends as it did before."""
    (tmp_path / "runtime").mkdir()
    code = f"""
import asyncio, os, signal
from dreamference.vllm_server import model_gate_key_usage as usage
from dreamference.vllm_server.model_gate_service import ModelGateService as Gate
async def run():
    gate = Gate(("127.0.0.1", 0), ("127.0.0.1", 1), {str(tmp_path)!r})
    gate.end_tap({{"key": "a" * 32, "requests": 1, "usage": None}})
    os.kill(os.getpid(), signal.SIGTERM)
    await asyncio.sleep(30)
usage.SAVE_AFTER_S = 20
asyncio.run(run())
"""
    ended = subprocess.run([sys.executable, "-c", code], timeout=15, check=False)
    assert ended.returncode == -signal.SIGTERM
    assert Usage.read(tmp_path / "runtime" / model_gate_key_usage.FILE)[Usage.day()]


def test_a_tap_that_ends_after_the_loop_stopped_is_counted_without_an_error(tmp_path):
    """#2326: a connection that is closed as the process ends has no event loop left."""
    (tmp_path / "runtime").mkdir()

    async def made():
        return ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))

    gate = asyncio.run(made())
    gate.end_tap({"key": "a" * 32, "requests": 1, "usage": None})
    assert Usage.read(tmp_path / "runtime" / model_gate_key_usage.FILE)[Usage.day()]


def test_what_is_not_a_count_is_not_read(tmp_path):
    path = tmp_path / "usage.json"
    good = dict.fromkeys(model_gate_key_usage.COUNTS, 1)
    key = "a" * 32
    days = {
        "2026-12-22": {key: good, "b" * 32: {**good, "requests": -1}, "c": good, "d" * 32: 3},
        "today": {key: good},
        "2026-12-21": [],
    }
    path.write_text(json.dumps({"days": days}), encoding="utf-8")
    assert Usage.read(path) == {"2026-12-22": {key: good}}
    for text in ("", "[]", '{"days": 1}', "[" * 100000):
        path.write_text(text, encoding="utf-8")
        assert Usage.read(path) == {}
