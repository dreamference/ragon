"""Sign-in, the air gap and per-key usage on the Messages route (RAGON_CLAUDE_API §8, row CA8).

The gate and the accounts service are the real ones; the engine is recorded, and a connection from
another machine is one whose address the test names.
"""

import asyncio
import http.client
import json
import re
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path
from types import SimpleNamespace

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, chunks, completion
from test_model_gate_claude import ASK, OLD, Gate

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.mcp_server.web_tools import WebTools
from dreamference.node.gate_web_service import GateWebService
from dreamference.vllm_server import model_gate, model_gate_key_usage
from dreamference.vllm_server import model_gate_claude_access as access
from dreamference.vllm_server.model_gate_claude_access import ModelGateClaudeAccess as Access
from dreamference.vllm_server.model_gate_key_usage import ModelGateKeyUsage as Usage
from dreamference.vllm_server.model_gate_service import ModelGateService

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
    """A gate with an accounts service, a web service that tells its level, and named peers."""

    def __init__(self, monkeypatch, switched_on=True):
        # A Unix socket's path has a small limit, which a test folder's could pass.
        self.kept = tempfile.TemporaryDirectory(prefix="q3a-", dir="/tmp")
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
        monkeypatch.setattr(WebTools, "airgapped_level", classmethod(lambda cls: self.tell()))
        monkeypatch.setattr(model_gate, "GATE_DIR", self.state)
        monkeypatch.setattr(model_gate_key_usage, "SAVE_AFTER_S", 0.01)
        monkeypatch.setattr(
            ModelGateService, "log", classmethod(lambda cls, line: self.lines.append(line))
        )
        self.tables(monkeypatch, folder)
        self.peer = None
        told = asyncio.StreamWriter.get_extra_info

        def peername(writer, name, default=None):
            named = name == "peername" and self.peer is not None
            return (self.peer, 4242) if named else told(writer, name, default)

        monkeypatch.setattr(asyncio.StreamWriter, "get_extra_info", peername)
        self.web = None
        self.serve_web()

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

    def serve_web(self):
        path = self.state / "runtime" / "web.sock"
        made = asyncio.run_coroutine_threadsafe(GateWebService.serve(path), self.loop)
        self.web = made.result(10)

    def key(self, name="work"):
        """A new API key, and its reference in the account store."""
        key = self.store.mint_key("t-alice", name)
        return key, self.store.key_references(self.user["user_id"])[name]

    def enforce(self):
        (self.state / "auth.json").write_text(json.dumps({"enforce": True}), encoding="utf-8")

    def used(self, reference):
        """What is written of a key's use today, once no write is due."""
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            counts = self.service.key_usage
            if counts is not None and counts.saving is not None and counts.saving.done():
                break
            time.sleep(0.01)
        rows = Usage.of_node().get(reference)
        return rows and tuple(rows[-1][name] for name in model_gate_key_usage.COUNTS)

    def close(self):
        self.loop.call_soon_threadsafe(self.web.close)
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


def test_no_credential_and_a_wrong_one_are_refused(node):
    node.enforce()
    assert "Sign in" in refusal(node.ask(), 401, "authentication_error")
    wrong = {**OLD, "x-api-key": "sk-ragon-wrong"}
    refusal(node.ask(wrong), 401, "authentication_error")
    refusal(node.ask({**wrong, "Authorization": "Basic x"}), 401, "authentication_error")
    assert node.engine.generated == []


def test_accounts_that_do_not_answer_are_a_reason_to_try_again(node):
    node.accounts.shutdown()
    node.accounts.server_close()
    answer = node.ask({**OLD, "x-api-key": "sk-ragon-any"})
    refusal(answer, 529, "overloaded_error")
    assert int(answer[1]["retry-after"]) > 0
    # So that the fixture can end them again.
    node.accounts = SimpleNamespace(shutdown=int, server_close=int)


def test_a_key_does_not_cross_the_network_in_the_clear(node):
    key, _ = node.key()
    node.service.tls_context = object()
    node.peer = LAN
    for carried in ({"x-api-key": key}, {"Authorization": f"Bearer {key}"}):
        assert "https" in refusal(node.ask({**OLD, **carried}), 403, "permission_error")
    assert node.engine.generated == []
    assert node.ask()[0] == 200  # Without one it is served, and counted, as on the other routes.
    assert sum(node.service.plain_counts.values()) == 1
    node.peer = None
    assert node.ask({**OLD, "x-api-key": key})[0] == 200


# -- the air gap -----------------------------------------------------------------------------------


@pytest.mark.parametrize("path", ["/v1/messages", "/v1/models"])
def test_with_the_air_gap_on_the_overlay_is_refused_and_the_local_network_served(node, path):
    key, _ = node.key()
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
    node.peer = OVERLAY
    node.loop.call_soon_threadsafe(node.web.close)
    (node.state / "runtime" / "web.sock").unlink()
    assert refusal(node.ask(), 403, "permission_error") == access.UNKNOWN
    node.peer = LAN
    assert node.ask()[0] == 200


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
    time.sleep(0.05)  # The chat route counts once its connection is closed.
    assert node.used(one) == (3, 300, 60)
    node.engine.queue(completion(usage={"prompt_tokens": 7, "completion_tokens": 1}))
    assert node.ask({**OLD, "x-api-key": second})[0] == 200
    assert (node.used(two), node.used(one)) == ((1, 7, 1), (3, 300, 60))
    # A refused request used nothing, and one without a key is nobody's.
    refusal(node.ask({**OLD, "x-api-key": first}, max_tokens=0), 400, "invalid_request_error")
    assert node.ask()[0] == 200
    assert node.used(one) == (3, 300, 60) and len(Usage.of_node()) == 2


def test_a_secondary_counts_for_the_key_its_primary_names(node):
    from dreamference.accounts.accounts_secondary import AccountsSecondary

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
    assert path.stat().st_mode & 0o777 == 0o600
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
