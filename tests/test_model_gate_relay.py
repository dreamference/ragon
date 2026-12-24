"""The relay's host side on the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, RS3).

The routes are driven in process with the request shapes Codex's host sends
(`app-server-transport/src/transport/remote_control/{protocol,server_api,enroll,clients}.rs`); a
fake accounts service answers `/oauth/userinfo`. No socket, no model. Without the change none of
this exists, so each test fails on the parent commit.
"""

import asyncio
import datetime
import json
from unittest.mock import Mock

import pytest

from dreamference.vllm_server import model_gate_relay as mgr

USERS = {
    "tok-ann": {"sub": "u-ann", "preferred_username": "ann"},
    "tok-bob": {"sub": "u-bob", "preferred_username": "bob"},
    "tok-nosub": {"preferred_username": "ghost"},
}
ENROLL = "/backend-api/wham/remote/control/server/enroll"
REFRESH = "/backend-api/wham/remote/control/server/refresh"
PAIR = "/backend-api/wham/remote/control/server/pair"
STATUS = "/backend-api/wham/remote/control/server/pair/status"


class Accounts:
    def __init__(self):
        self.calls = 0
        self.down = False

    async def fetch(self, target, bearer):
        assert target == "/oauth/userinfo"
        self.calls += 1
        if self.down:
            raise OSError("down")
        user = USERS.get(bearer)
        return (200, user) if user else (401, None)


class Clock:
    def __init__(self):
        self.t = 1_800_000_000.0

    def __call__(self):
        return self.t


@pytest.fixture
def env():
    accounts, clock = Accounts(), Clock()
    hosts = mgr.RelayHosts(mgr.RelayAccount.from_userinfo(accounts.fetch), now=clock)
    return hosts, accounts, clock


def call(hosts, method, path, body=None, bearer=None, **more):
    """One request; `more` are extra headers, `x_codex_installation_id="..."` and the like."""
    headers = [(b"authorization", f"Bearer {bearer}".encode())] if bearer else []
    for name, value in more.items():
        if value is not None:
            headers.append((name.replace("_", "-").encode(), value.encode()))
    raw = body if isinstance(body, bytes) else json.dumps(body or {}).encode()
    return asyncio.run(hosts.handle(method, path, headers, raw))


def enroll(hosts, bearer="tok-ann", installation="inst-1", name="laptop"):
    body = {
        "name": name,
        "os": "linux",
        "arch": "aarch64",
        "app_server_version": "0.158.0",
        "installation_id": installation,
    }
    return call(hosts, "POST", ENROLL, body, bearer, x_codex_installation_id=installation)


def refresh(hosts, server_id, bearer="tok-ann", installation="inst-1"):
    body = {"server_id": server_id, "installation_id": installation}
    return call(hosts, "POST", REFRESH, body, bearer, x_codex_installation_id=installation)


def expiry(text):
    assert text.endswith("Z")
    return datetime.datetime.fromisoformat(text).timestamp()


def test_enroll_answers_codex_shape_and_records_the_bearers_account(env):
    hosts, _, clock = env
    status, body = call(
        hosts,
        "POST",
        ENROLL,
        {
            "name": "laptop",
            "os": "linux",
            "arch": "x",
            "app_server_version": "1",
            "installation_id": "inst-1",
            "owner": "u-bob",
        },
        "tok-ann",
        x_codex_installation_id="inst-1",
        chatgpt_account_id="u-bob",
    )
    assert status == 200
    assert set(body) == {"server_id", "environment_id", "remote_control_token", "expires_at"}
    assert body["server_id"].startswith("srv_") and body["environment_id"].startswith("env_")
    assert expiry(body["expires_at"]) == clock.t + mgr.TOKEN_TTL_S
    assert hosts.owner_of(body["server_id"]) == "u-ann"
    host = hosts.host_for_token(body["remote_control_token"], body["server_id"], "inst-1")
    assert host is not None and host.owner_name == "ann"
    assert body["remote_control_token"].encode() not in repr(hosts.__dict__).encode()


@pytest.mark.parametrize(
    ("bearer", "installation", "body", "status"),
    [
        (None, "inst-1", None, 401),
        ("sk-ragon-abc", "inst-1", None, 401),
        ("tok-nobody", "inst-1", None, 401),
        ("tok-nosub", "inst-1", None, 401),
        ("tok-ann", "other", None, 400),
        ("tok-ann", None, None, 400),
        ("tok-ann", "inst-1", b"[1]", 400),
        ("tok-ann", "inst-1", b"{", 400),
        ("tok-ann", "inst-1", b" " * (mgr.MAX_BODY + 1), 413),
        ("tok-ann", "inst-1", {"installation_id": "inst-1", "name": "x" * 300}, 400),
    ],
)
def test_enroll_refusals(env, bearer, installation, body, status):
    hosts, accounts, _ = env
    if body is None:
        body = {
            "name": "n",
            "os": "o",
            "arch": "a",
            "app_server_version": "v",
            "installation_id": "inst-1",
        }
    got, answer = call(hosts, "POST", ENROLL, body, bearer, x_codex_installation_id=installation)
    assert got == status and "detail" in answer
    assert not hosts.hosts
    if bearer and bearer.startswith("sk-ragon-"):
        assert accounts.calls == 0


def test_enroll_handles_decoder_recursion_failure(env, monkeypatch):
    hosts, _, _ = env
    decoder = Mock(wraps=json)
    decoder.loads.side_effect = RecursionError
    with monkeypatch.context() as patch:
        patch.setattr(mgr, "json", decoder)
        assert call(hosts, "POST", ENROLL, b"{}", "tok-ann", x_codex_installation_id="inst-1") == (
            400,
            {"detail": "Request body is not JSON"},
        )
    decoder.loads.assert_called_once_with(b"{}")
    assert not hosts.hosts
    assert enroll(hosts)[0] == 200


def test_accounts_service_down_is_503_and_userinfo_is_cached(env):
    hosts, accounts, _ = env
    accounts.down = True
    assert enroll(hosts)[0] == 503
    accounts.down = False
    assert enroll(hosts)[0] == 200
    assert enroll(hosts, installation="inst-2")[0] == 200
    assert accounts.calls == 2


def test_another_account_cannot_take_over_an_installation(env):
    hosts, _, _ = env
    _, ann = enroll(hosts)
    status, bob = enroll(hosts, bearer="tok-bob")
    assert status == 200 and bob["server_id"] != ann["server_id"]
    assert bob["environment_id"] != ann["environment_id"]
    assert hosts.owner_of(ann["server_id"]) == "u-ann"
    assert hosts.host_for_token(ann["remote_control_token"], ann["server_id"], "inst-1")
    assert refresh(hosts, ann["server_id"], bearer="tok-bob") == (404, {"detail": mgr.NOT_FOUND})


def test_reenrol_keeps_the_environment_and_kills_the_old_token(env):
    hosts, _, _ = env
    gone = []
    hosts.gone_listeners.append(gone.append)
    _, first = enroll(hosts)
    _, second = enroll(hosts)
    assert second["environment_id"] == first["environment_id"]
    assert second["server_id"] != first["server_id"] and gone == [first["server_id"]]
    assert hosts.host_for_token(first["remote_control_token"], first["server_id"], "inst-1") is None
    assert (
        call(hosts, "POST", PAIR, {"manual_code": False}, first["remote_control_token"])[0] == 401
    )


def test_refresh_issues_a_new_token_with_the_same_ids(env):
    hosts, _, clock = env
    _, first = enroll(hosts)
    clock.t += 3000
    status, body = refresh(hosts, first["server_id"])
    assert status == 200
    assert (body["server_id"], body["environment_id"]) == (
        first["server_id"],
        first["environment_id"],
    )
    assert body["remote_control_token"] != first["remote_control_token"]
    assert expiry(body["expires_at"]) == clock.t + mgr.TOKEN_TTL_S
    assert call(hosts, "POST", PAIR, {}, first["remote_control_token"])[0] == 401
    assert call(hosts, "POST", PAIR, {}, body["remote_control_token"])[0] == 200
    assert refresh(hosts, first["server_id"], installation="inst-9")[0] == 404
    assert refresh(hosts, "srv_unknown") == (404, {"detail": mgr.NOT_FOUND})


def test_after_a_gate_restart_refresh_answers_404_so_codex_enrols_again(env):
    hosts, accounts, clock = env
    _, first = enroll(hosts)
    fresh = mgr.RelayHosts(mgr.RelayAccount.from_userinfo(accounts.fetch), now=clock)
    assert refresh(fresh, first["server_id"]) == (404, {"detail": "Remote app server not found"})
    assert call(fresh, "POST", PAIR, {}, first["remote_control_token"])[0] == 401
    assert enroll(fresh)[0] == 200


def test_an_expired_token_is_refused_until_refreshed(env):
    hosts, _, clock = env
    _, first = enroll(hosts)
    clock.t += mgr.TOKEN_TTL_S
    token, server = first["remote_control_token"], first["server_id"]
    assert hosts.host_for_token(token, server, "inst-1") is None
    assert call(hosts, "POST", PAIR, {}, token)[0] == 401
    _, body = refresh(hosts, server)
    assert hosts.host_for_token(body["remote_control_token"], server, "inst-1") is not None
    assert hosts.host_for_token(body["remote_control_token"], server, "inst-2") is None


def test_pairing_is_claimed_once_by_the_hosts_own_account(env):
    hosts, _, clock = env
    _, host = enroll(hosts)
    token = host["remote_control_token"]
    status, pair = call(hosts, "POST", PAIR, {"manual_code": True}, token)
    assert status == 200
    assert set(pair) == {
        "pairing_code",
        "manual_pairing_code",
        "server_id",
        "environment_id",
        "expires_at",
    }
    assert expiry(pair["expires_at"]) == clock.t + mgr.PAIRING_TTL_S
    manual = pair["manual_pairing_code"]
    assert len(manual) == 9 and manual[4] == "-"
    assert call(hosts, "POST", STATUS, {"manual_pairing_code": manual}, token) == (
        200,
        {"claimed": False},
    )
    claim = {"manual_pairing_code": manual.replace("-", "").lower(), "display_name": "phone"}
    assert call(hosts, "POST", mgr.CLAIM_PATH, claim, "tok-bob")[0] == 404
    status, paired = call(hosts, "POST", mgr.CLAIM_PATH, claim, "tok-ann")
    assert status == 200 and paired["server_id"] == host["server_id"]
    assert hosts.client_allowed(host["environment_id"], paired["client_id"])
    assert call(hosts, "POST", STATUS, {"pairing_code": pair["pairing_code"]}, token) == (
        200,
        {"claimed": True},
    )
    assert (
        call(hosts, "POST", mgr.CLAIM_PATH, {"pairing_code": pair["pairing_code"]}, "tok-ann")[0]
        == 404
    )


def test_pair_status_refuses_other_hosts_codes_and_ambiguous_bodies(env):
    hosts, _, clock = env
    _, one = enroll(hosts)
    _, two = enroll(hosts, installation="inst-2")
    _, pair = call(hosts, "POST", PAIR, {}, one["remote_control_token"])
    assert pair["manual_pairing_code"] is None
    code = {"pairing_code": pair["pairing_code"]}
    assert call(hosts, "POST", STATUS, code, two["remote_control_token"])[0] == 404
    both = {**code, "manual_pairing_code": "ABCD-EFGH"}
    assert call(hosts, "POST", STATUS, both, one["remote_control_token"])[0] == 400
    assert call(hosts, "POST", STATUS, code, "tok-ann")[0] == 401
    clock.t += mgr.PAIRING_TTL_S
    assert call(hosts, "POST", STATUS, code, one["remote_control_token"])[0] == 404
    assert call(hosts, "POST", mgr.CLAIM_PATH, code, "tok-ann")[0] == 404


def test_codes_per_host_and_failed_claims_are_bounded(env):
    hosts, _, _ = env
    _, host = enroll(hosts)
    codes = [
        call(hosts, "POST", PAIR, {"manual_code": True}, host["remote_control_token"])[1]
        for _ in range(mgr.MAX_CODES_PER_HOST + 1)
    ]
    assert len(hosts.codes) == 2 * mgr.MAX_CODES_PER_HOST
    first = {"pairing_code": codes[0]["pairing_code"]}
    assert call(hosts, "POST", STATUS, first, host["remote_control_token"])[0] == 404
    for _ in range(mgr.MAX_CLAIM_FAILURES):
        assert call(hosts, "POST", mgr.CLAIM_PATH, {"pairing_code": "guess"}, "tok-bob")[0] == 404
    last = {"pairing_code": codes[-1]["pairing_code"]}
    assert call(hosts, "POST", mgr.CLAIM_PATH, last, "tok-bob")[0] == 429
    assert call(hosts, "POST", mgr.CLAIM_PATH, last, "tok-ann")[0] == 200


def paired_clients(hosts, host, count):
    ids = []
    for _ in range(count):
        _, pair = call(hosts, "POST", PAIR, {}, host["remote_control_token"])
        ids.append(
            call(hosts, "POST", mgr.CLAIM_PATH, {"pairing_code": pair["pairing_code"]}, "tok-ann")[
                1
            ]["client_id"]
        )
        hosts.now.t += 1
    return ids


def test_client_list_pages_in_both_orders(env):
    hosts, _, _ = env
    _, host = enroll(hosts)
    ids = paired_clients(hosts, host, 5)
    base = f"/backend-api/wham/remote/control/environments/{host['environment_id']}/clients"
    seen, cursor = [], None
    while True:
        query = "?limit=2" + (f"&cursor={cursor}" if cursor else "")
        status, page = call(hosts, "GET", base + query, bearer="tok-ann")
        assert status == 200
        seen += [item["client_id"] for item in page["items"]]
        cursor = page["cursor"]
        if cursor is None:
            break
    assert seen == ids
    item = page["items"][-1]
    assert set(item) == {"client_id", *mgr.CLIENT_FIELDS, "last_seen_at"}
    _, desc = call(hosts, "GET", base + "?order=desc&limit=3", bearer="tok-ann")
    assert [i["client_id"] for i in desc["items"]] == ids[::-1][:3]
    seen, cursor = [], None
    while True:
        query = "?order=desc&limit=2" + (f"&cursor={cursor}" if cursor else "")
        _, page = call(hosts, "GET", base + query, bearer="tok-ann")
        seen += [item["client_id"] for item in page["items"]]
        cursor = page["cursor"]
        if cursor is None:
            break
    assert seen == ids[::-1]
    for bad in (
        "?limit=0",
        "?limit=x",
        "?order=up",
        "?cursor=nope",
        "?cursor=nan|x",
        "?cursor=inf|x",
    ):
        assert call(hosts, "GET", base + bad, bearer="tok-ann")[0] == 400


def test_a_cursor_with_a_non_finite_time_is_refused(env):
    hosts, _, _ = env
    _, host = enroll(hosts)
    paired_clients(hosts, host, 3)
    base = f"/backend-api/wham/remote/control/environments/{host['environment_id']}/clients"
    for bad in ("nan|x", "inf|x", "-inf|x", "NaN|x"):
        status, _ = call(hosts, "GET", base + "?cursor=" + bad, bearer="tok-ann")
        assert status == 400, bad


def test_revoke_and_foreign_environments(env):
    hosts, _, _ = env
    revoked = []
    hosts.revoke_listeners.append(lambda e, c: revoked.append((e, c)))
    _, host = enroll(hosts)
    (client,) = paired_clients(hosts, host, 1)
    environment = host["environment_id"]
    base = f"/backend-api/wham/remote/control/environments/{environment}/clients"
    assert call(hosts, "GET", base, bearer="tok-bob") == (404, {"detail": mgr.NOT_FOUND})
    assert call(hosts, "DELETE", f"{base}/{client}", bearer="tok-bob")[0] == 404
    assert call(hosts, "GET", base, bearer="sk-ragon-key")[0] == 401
    encoded = "/backend-api/wham/remote/control/environments/env%20%2F%3F/clients"
    assert call(hosts, "GET", encoded, bearer="tok-ann")[0] == 404
    assert call(hosts, "DELETE", f"{base}/{client}", bearer="tok-ann") == (200, {})
    assert revoked == [(environment, client)] and not hosts.client_allowed(environment, client)
    assert call(hosts, "DELETE", f"{base}/{client}", bearer="tok-ann")[0] == 404
    assert call(hosts, "PUT", base, bearer="tok-ann")[0] == 405


def test_linked_host_is_the_owners_connected_host(env):
    hosts, _, clock = env
    _, one = enroll(hosts)
    _, two = enroll(hosts, installation="inst-2")
    assert hosts.linked_host("u-ann") is None
    hosts.touch(one["server_id"], connected=True, device_kind="desktop")
    clock.t += 5
    hosts.touch(two["server_id"], connected=True)
    assert hosts.linked_host("u-ann").server_id == two["server_id"]
    hosts.touch(two["server_id"], connected=False)
    assert hosts.linked_host("u-ann").server_id == one["server_id"]
    assert hosts.linked_host("u-bob") is None


def test_hosts_per_account_are_bounded_and_idle_hosts_expire(env):
    hosts, _, clock = env
    for n in range(mgr.MAX_HOSTS_PER_ACCOUNT):
        assert enroll(hosts, installation=f"inst-{n}")[0] == 200
    assert enroll(hosts, installation="one-more")[0] == 409
    assert enroll(hosts, installation="inst-0")[0] == 200
    assert enroll(hosts, bearer="tok-bob")[0] == 200
    clock.t += mgr.HOST_IDLE_S + 1
    assert enroll(hosts, bearer="tok-bob", installation="fresh")[0] == 200
    assert [h.owner for h in hosts.hosts.values()] == ["u-bob"]
    assert len(hosts.environments) == 1


def test_serves_only_the_relay_paths():
    assert mgr.RelayHosts.serves("POST", ENROLL)
    assert mgr.RelayHosts.serves("GET", "/backend-api/wham/remote/control/server")
    assert mgr.RelayHosts.serves("POST", mgr.CLAIM_PATH)
    assert not mgr.RelayHosts.serves("GET", mgr.CLAIM_PATH)
    assert not mgr.RelayHosts.serves("POST", "/backend-api/wham/tasks")
