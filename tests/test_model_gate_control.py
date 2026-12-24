"""Remote control through the primary's gate (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, S23).

The gate side of rows 1-4 wired together: a scripted host on the relay hub, controllers over a
real loopback WebSocket into `ModelGateControl`, the accounts service replaced by a stand-in for
`/oauth/userinfo`, `/ragon/v1/users/me` and the watch audit routes. No model.
"""

import asyncio
import base64
import json
import re
import threading
from pathlib import Path

import pytest

from dreamference.vllm_server import model_gate_control as control_module
from dreamference.vllm_server import model_gate_router as router
from dreamference.vllm_server.model_gate_service import ModelGateService

ENROLL = "/backend-api/wham/remote/control/server/enroll"
PEOPLE = {
    "tok-owner": {"sub": "u-owner", "name": "owner", "role": "user"},
    "tok-device": {"sub": "u-owner", "name": "owner", "role": "user"},
    "tok-admin": {"sub": "u-admin", "name": "admin", "role": "admin"},
    "tok-other": {"sub": "u-other", "name": "other", "role": "user"},
}


class Accounts:
    """The accounts service as the gate sees it: GETs by `fetch`, the watch routes by `post`."""

    def __init__(self):
        self.posts = []
        self.watch_status = 200

    async def fetch(self, target, bearer=None):
        person = PEOPLE.get(bearer or "")
        if person is None:
            return 401, None
        if target == "/oauth/userinfo":
            return 200, {
                "sub": person["sub"],
                "name": person["name"],
                "preferred_username": person["name"],
            }
        if target == "/ragon/v1/users/me":
            return 200, {"username": person["name"], "role": person["role"]}
        return 404, None

    async def post(self, target, body, bearer=None):
        self.posts.append((target, body, bearer))
        if target.endswith("/watch"):
            if self.watch_status != 200 or PEOPLE.get(bearer or "", {}).get("role") != "admin":
                return 403, {"error": {"code": "forbidden"}}
            return 200, {"watch": "secret-1", "id": "w-public"}
        if target.endswith("/end"):
            return 200, {"ended": True}
        return 200, {"ok": True}


class Host:
    """A scripted Codex host on the hub: answers requests, can push a notification."""

    def __init__(self, control):
        self.control = control
        self.to_host = asyncio.Queue()
        self.to_relay = asyncio.Queue()
        self.seen = []
        self.seq = {}

    async def send(self, message):
        await self.to_host.put(json.loads(json.dumps(message)))

    async def recv(self):
        return await self.to_relay.get()

    async def close(self):
        self.to_relay.put_nowait(None)

    async def answer(self, envelope, message):
        key = (envelope["client_id"], envelope["stream_id"])
        self.seq[key] = self.seq.get(key, 0) + 1
        await self.to_relay.put(
            {
                "type": "server_message",
                "message": message,
                "client_id": key[0],
                "stream_id": key[1],
                "seq_id": self.seq[key],
            }
        )

    async def script(self):
        while True:
            envelope = await self.to_host.get()
            if envelope.get("type") != "client_message":
                continue
            message = envelope["message"]
            self.seen.append(message)
            if message.get("method") == "turn/start":
                note = {"method": "thread/status/changed", "params": {"threadId": "th-live"}}
                await self.answer(envelope, note)
            if "id" in message:
                await self.answer(
                    envelope, {"id": message["id"], "result": {"m": message["method"]}}
                )


async def world(*, desktop=False):
    accounts = Accounts()
    control = control_module.ModelGateControl(
        ("127.0.0.1", 9), accounts.fetch, ModelGateService.respond, lambda _line: None
    )
    control.post = accounts.post
    headers = [
        (b"authorization", b"Bearer tok-owner"),
        (b"x-codex-installation-id", b"inst-1"),
    ]
    body = {"name": "laptop", "os": "linux", "arch": "a", "app_server_version": "v"}
    enroll_path = control_module.DESKTOP_SERVER_PATH + "/enroll" if desktop else ENROLL
    status, enrolled = await control.hosts.handle(
        "POST", enroll_path, headers, json.dumps({**body, "installation_id": "inst-1"}).encode()
    )
    assert status == 200, enrolled
    host = Host(control)
    record = control.hosts.hosts[enrolled["server_id"]]
    host_headers = [
        (b"authorization", f"Bearer {enrolled['remote_control_token']}".encode()),
        (b"x-codex-server-id", enrolled["server_id"].encode()),
        (b"x-codex-name", base64.b64encode(b"laptop")),
        (b"x-codex-protocol-version", b"3"),
        (b"x-codex-installation-id", b"inst-1"),
    ]
    host.tasks = [
        asyncio.create_task(control.hub.serve_host(record, host, host_headers)),
        asyncio.create_task(host.script()),
    ]
    await asyncio.sleep(0.02)

    async def serve(reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        request = ModelGateService.parse_head(head)
        if await control.answer(reader, writer, request):
            writer.close()
            return
        if not await control.attach(reader, writer, request[2], ("cli", "127.0.0.1")):
            await ModelGateService.respond(writer, 418, "Not Relayed", {"placed": True})
        writer.close()

    server = await asyncio.start_server(serve, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    host.enrolled = enrolled
    return control, accounts, host, record, server, port


async def attach(port, bearer, watch=None, *, paired_client=None):
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    extra = f"Ragon-Watch: {watch}\r\n" if watch else ""
    if paired_client is not None:
        extra += f"Ragon-Paired-Client: {paired_client}\r\n"
    writer.write(
        (
            "GET / HTTP/1.1\r\nHost: gate\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
            f"Authorization: Bearer {bearer}\r\n{extra}\r\n"
        ).encode()
    )
    head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 2)
    status = int(head.split(b" ")[1])
    if status != 101:
        return status, head + await reader.read(), None
    return status, head, router.WsLink(reader, writer, server_side=False)


async def http(port, method, path, bearer=None, *, body=None):
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    auth = f"Authorization: Bearer {bearer}\r\n" if bearer else ""
    payload = json.dumps(body).encode() if body is not None else b""
    writer.write(
        f"{method} {path} HTTP/1.1\r\nHost: gate\r\n{auth}Content-Length: {len(payload)}\r\n\r\n".encode()
        + payload
    )
    raw = await asyncio.wait_for(reader.read(), 2)
    writer.close()
    status = int(raw.split(b" ")[1])
    return status, json.loads(raw.partition(b"\r\n\r\n")[2] or b"null")


async def recv(link):
    return await asyncio.wait_for(link.recv(), 2)


def run(body, *, desktop=False):
    async def main():
        made = await world(desktop=desktop)
        try:
            await body(*made)
        finally:
            made[4].close()
            for task in made[2].tasks:
                task.cancel()
            await asyncio.gather(*made[2].tasks, return_exceptions=True)
            await asyncio.sleep(0.05)  # let the handlers' closing pumps finish

    asyncio.run(main())


def test_the_owner_drives_their_linked_host_through_the_front_door():
    async def body(control, accounts, host, record, server, port):
        status, head, link = await attach(port, "tok-owner")
        assert status == 101
        assert b"Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=" in head
        await link.send({"id": 1, "method": "turn/start", "params": {"threadId": "th-1"}})
        first = await recv(link)
        second = await recv(link)
        assert {"method": "thread/status/changed", "params": {"threadId": "th-live"}} in (
            first,
            second,
        )
        assert {"id": 1, "result": {"m": "turn/start"}} in (first, second)
        assert accounts.posts == []  # a drive writes no watch line

    run(body)


def test_a_new_controller_gets_the_paired_host_with_the_fewest_streams():
    async def body(control, accounts, host, record, server, port):
        owner = control_module.RelayAccount("u-owner", "owner")
        listed = {"name": "desk", "os": "linux", "arch": "a", "app_server_version": "v"}
        enrolled = control.hosts.enroll(owner, "inst-2", {**listed, "installation_id": "inst-2"})
        other = control.hosts.hosts[enrolled["server_id"]]
        desk = Host(control)
        host.tasks.append(asyncio.create_task(control.hub.serve_host(other, desk, [])))
        await asyncio.sleep(0)  # serve_host registers the socket before its first read
        for row in (record, other):
            code = control.hosts.pair(row, {})["pairing_code"]
            control.hosts.claim(owner, {"pairing_code": code})
        for busy, free in ((record, other), (other, record)):
            # The busier host was seen last, so the tie-breaker alone would choose it.
            busy.last_seen, free.last_seen = 200.0, 100.0
            links = [control.hub.open_stream(row, owner.sub, "drive") for row in (busy, busy, free)]
            assert control.paired_target(owner.sub)[0] is free
            for link in links:
                await link.close()
            assert control.paired_target(owner.sub)[0] is busy  # equal again: seen last wins

    run(body)


def test_an_account_without_a_linked_host_is_placed_as_before():
    async def body(control, accounts, host, record, server, port):
        status, raw, _ = await attach(port, "tok-other")
        assert status == 418 and b"placed" in raw

    run(body)


def test_an_admin_watches_read_only_with_start_and_end_lines():
    async def body(control, accounts, host, record, server, port):
        status, _, watcher = await attach(port, "tok-admin", watch=record.server_id)
        assert status == 101
        [(target, start, bearer)] = accounts.posts
        assert (target, bearer) == ("/ragon/v1/control/watch", "tok-admin")
        assert (start["owner"], start["host"], start["client"]) == (
            "u-owner",
            record.server_id,
            "cli",
        )
        # A read reaches the host and its answer comes back.
        await watcher.send({"id": 7, "method": "thread/read", "params": {"threadId": "th-9"}})
        assert await recv(watcher) == {"id": 7, "result": {"m": "thread/read"}}
        # Input is answered here with -32600 and never reaches the host.
        await watcher.send({"id": 8, "method": "turn/start", "params": {"threadId": "th-9"}})
        refused = await recv(watcher)
        assert refused["id"] == 8 and refused["error"]["code"] == -32600
        # So are file, command and config requests; a watcher's answer to a server request is
        # dropped. None of them reaches the host.
        for number, method in enumerate(("fs/writeFile", "command/exec", "config/value/write"), 20):
            await watcher.send({"id": number, "method": method, "params": {}})
            assert (await recv(watcher))["error"]["code"] == -32600
        await watcher.send({"id": "approval-1", "result": {"decision": "accept"}})
        await watcher.send({"id": 30, "method": "thread/list", "params": {}})
        assert await recv(watcher) == {"id": 30, "result": {"m": "thread/list"}}
        refused = {"turn/start", "fs/writeFile", "command/exec", "config/value/write"}
        assert all(seen.get("method") not in refused for seen in host.seen)
        assert all("result" not in seen for seen in host.seen)
        # The owner's live notifications are copied to the watcher; the owner's answers are not.
        _, _, owner = await attach(port, "tok-owner")
        await owner.send({"id": 1, "method": "turn/start", "params": {"threadId": "th-live"}})
        copied = await recv(watcher)
        assert copied == {"method": "thread/status/changed", "params": {"threadId": "th-live"}}
        await watcher.close()
        for _ in range(50):
            if any(target.endswith("/end") for target, _, _ in accounts.posts):
                break
            await asyncio.sleep(0.02)
        [end] = [body for target, body, _ in accounts.posts if target.endswith("/end")]
        assert end["watch"] == "secret-1" and end["reason"] == "closed"
        assert set(end["threads"]) == {"th-9", "th-live"}

    run(body)


def test_another_account_is_refused_403_before_the_upgrade():
    async def body(control, accounts, host, record, server, port):
        status, _, _ = await attach(port, "tok-other", watch=record.server_id)
        assert status == 403
        assert [target for target, _, _ in accounts.posts] == ["/ragon/v1/control/watch"]

    run(body)


def test_a_watch_the_accounts_service_does_not_confirm_never_upgrades():
    async def body(control, accounts, host, record, server, port):
        accounts.watch_status = 503
        status, _, _ = await attach(port, "tok-admin", watch=record.server_id)
        assert status == 403
        assert host.seen == []

    run(body)


def test_watching_an_unknown_host_is_403():
    async def body(control, accounts, host, record, server, port):
        status, _, _ = await attach(port, "tok-admin", watch="no-such-host")
        assert status == 403 and accounts.posts == []

    run(body)


def test_the_owner_naming_their_own_host_drives_it():
    async def body(control, accounts, host, record, server, port):
        status, _, link = await attach(port, "tok-owner", watch=record.server_id)
        assert status == 101
        await link.send({"id": 2, "method": "turn/start", "params": {}})
        answers = [await recv(link), await recv(link)]
        assert {"id": 2, "result": {"m": "turn/start"}} in answers
        assert accounts.posts == []

    run(body)


class BrokenWriter:
    """A controller whose connection is lost while the gate answers its upgrade."""

    def __init__(self, error):
        self.error = error
        self.closed = False

    def write(self, data):
        pass

    async def drain(self):
        raise self.error

    def close(self):
        self.closed = True


def told_closed(host):
    """Records what the gate sends the host from now on, for the `client_closed` it owes it."""
    sent = []
    real = host.send

    async def send(message):
        sent.append(message["type"])
        await real(message)

    host.send = send
    return sent


@pytest.mark.parametrize("key", [True, False])
@pytest.mark.parametrize("error", [ConnectionResetError, asyncio.CancelledError])
def test_an_upgrade_that_cannot_be_answered_frees_its_place_on_the_host(error, key):
    async def body(control, accounts, host, record, server, port):
        sent = told_closed(host)
        headers = [(b"authorization", b"Bearer tok-owner")]
        if key:
            headers.append((b"sec-websocket-key", b"dGhlIHNhbXBsZSBub25jZQ=="))
        writer = BrokenWriter(error())
        with pytest.raises(error):
            await control.attach(asyncio.StreamReader(), writer, headers, ("cli", "127.0.0.1"))
        assert control.hub.streams[record.server_id] == {}
        assert sent == ["client_closed"]

    run(body)


def test_a_cancelled_attach_frees_its_place_on_the_host_and_closes_the_controller():
    async def body(control, accounts, host, record, server, port):
        sent = told_closed(host)
        attached = []
        real = control.attach

        async def noted(*args):
            attached.append(asyncio.current_task())
            return await real(*args)

        control.attach = noted
        status, _, client = await attach(port, "tok-owner")
        assert status == 101
        await client.send({"id": 1, "method": "thread/list"})
        assert (await recv(client))["id"] == 1
        assert len(control.hub.streams[record.server_id]) == 1
        attached[0].cancel()
        assert await recv(client) is None, "the controller's socket was left open"
        await asyncio.gather(*attached, return_exceptions=True)
        assert control.hub.streams[record.server_id] == {}
        assert sent[-1] == "client_closed"

    run(body)


def test_the_hosts_listing_shows_owners_to_admins_and_own_hosts_to_users():
    async def body(control, accounts, host, record, server, port):
        status, listed = await http(port, "GET", "/ragon/v1/control/hosts", "tok-admin")
        assert status == 200
        [shown] = listed["hosts"]
        assert (shown["server_id"], shown["owner"], shown["owner_name"]) == (
            record.server_id,
            "u-owner",
            "owner",
        )
        assert "remote_control_token" not in json.dumps(listed)
        assert (await http(port, "GET", "/ragon/v1/control/hosts", "tok-owner"))[1]["hosts"][0].get(
            "owner"
        ) is None
        assert await http(port, "GET", "/ragon/v1/control/hosts", "tok-other") == (
            200,
            {"hosts": []},
        )
        assert (await http(port, "GET", "/ragon/v1/control/hosts"))[0] == 401
        assert (await http(port, "POST", "/ragon/v1/control/hosts", "tok-admin"))[0] == 405

    run(body)


def test_relay_routes_and_the_host_socket_are_answered_before_the_gates_bearer_check():
    async def body(control, accounts, host, record, server, port):
        assert control.serves("POST", ENROLL, [])
        assert control.serves(
            "GET", "/backend-api/wham/remote/control/server", [(b"upgrade", b"websocket")]
        )
        assert not control.serves("GET", "/v1/models", [])
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(
            b"GET /backend-api/wham/remote/control/server HTTP/1.1\r\nHost: gate\r\n"
            b"Upgrade: websocket\r\nConnection: Upgrade\r\n"
            b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nx-codex-server-id: nope\r\n"
            b"x-codex-installation-id: inst-1\r\nx-codex-protocol-version: 3\r\n"
            b"Authorization: Bearer x\r\n\r\n"
        )
        raw = await asyncio.wait_for(reader.read(), 2)
        # An unknown server id (the registry is in memory: every host after a gate restart) is
        # 404 with the detail on which Codex enrols again; the gate's bearer check never ran.
        assert raw.startswith(b"HTTP/1.1 404")
        assert json.loads(raw.partition(b"\r\n\r\n")[2]) == {
            "detail": "Remote app server not found"
        }

    run(body)


def test_a_revoked_watch_ends_closes_the_watcher_and_leaves_no_observer():
    async def body(control, accounts, host, record, server, port):
        control.recheck_s = 0.05
        real = accounts.post

        async def revoking(target, body, bearer=None):
            if target.endswith("/check"):
                accounts.posts.append((target, body, bearer))
                return 403, {"error": {"code": "revoked"}}
            return await real(target, body, bearer)

        control.post = revoking
        status, _, watcher = await attach(port, "tok-admin", watch=record.server_id)
        assert status == 101
        assert await asyncio.wait_for(watcher.recv(), 2) is None
        for _ in range(50):
            if any(target.endswith("/end") for target, _, _ in accounts.posts):
                break
            await asyncio.sleep(0.02)
        [end] = [body for target, body, _ in accounts.posts if target.endswith("/end")]
        assert end["reason"] == "revoked"
        assert control.hub.observers == []

    run(body)


def test_a_watch_of_a_host_that_is_not_linked_is_503_and_writes_nothing():
    async def body(control, accounts, host, record, server, port):
        record.connected = False
        status, _, _ = await attach(port, "tok-admin", watch=record.server_id)
        assert status == 503 and accounts.posts == []

    run(body)


def test_the_watch_routes_over_the_real_accounts_service(tmp_path):
    from dreamference.accounts import AccountsService, AccountsStore
    from dreamference.accounts.accounts_control_watch import AccountsControlWatch
    from dreamference.audit.admin_audit import AdminAudit

    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    store.create_user("t-admin", "admin-pass-1")
    owner = store.create_user("t-owner", "owner-pass-2")
    oauth = AccountsService.build(store, tmp_path / "key.pem")
    audit = AdminAudit(path=tmp_path / "audit.jsonl", journal=lambda _line: None)
    oauth.control_watch = AccountsControlWatch(oauth, audit=audit)
    oauth.routes.update(oauth.control_watch.routes())
    form = "grant_type=password&username=t-admin&password=admin-pass-1&client_id=app_EMoamEEZ73f0CkXaXp7hrann"
    status, _, tokens = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, form.encode()
    )
    assert status == 200
    httpd = AccountsService.server(oauth, port=0)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()

    async def main():
        address = ("127.0.0.1", httpd.server_address[1])
        control = control_module.ModelGateControl(address, None, None, lambda _line: None)
        fields = {
            "owner": owner["user_id"],
            "host": "srv-1",
            "session": "watch/srv-1",
            "client": "cli",
        }
        status, started = await control.post(
            "/ragon/v1/control/watch", fields, tokens["access_token"]
        )
        assert status == 200 and started["id"].startswith("w-")
        assert (await control.post("/ragon/v1/control/watch/check", {"watch": started["watch"]}))[
            0
        ] == 200
        end = {"watch": started["watch"], "reason": "closed", "threads": ["th-1"]}
        assert await control.post("/ragon/v1/control/watch/end", end) == (200, {"ended": True})

    try:
        asyncio.run(main())
    finally:
        httpd.shutdown()
        httpd.server_close()
    lines = [json.loads(raw) for raw in (tmp_path / "audit.jsonl").read_text().splitlines()]
    assert [line["action"] for line in lines] == ["session.watch.start", "session.watch.end"]
    assert (
        lines[1]["inputs"]["threads"] == ["th-1"]
        and lines[1]["inputs"]["owner"] == owner["user_id"]
    )


def test_desktop_requires_its_paired_device_credential_and_revokes_the_live_stream():
    async def body(control, accounts, host, record, server, port):
        pair_route = control_module.DESKTOP_SERVER_PATH + "/pair"
        claim_route = control_module.relay.CLAIM_PATH
        environment_url = (
            control_module.relay.DESKTOP_PREFIX + f"environments/{record.environment_id}/clients"
        )
        assert (await attach(port, "tok-device"))[0] == 418  # no default desktop attach
        assert (await attach(port, "tok-device", watch=record.server_id))[0] == 403
        assert (
            await http(
                port,
                "POST",
                ENROLL.replace("/enroll", "/pair"),
                host.enrolled["remote_control_token"],
                body={"manual_code": True},
            )
        )[0] == 404

        status, pair = await http(
            port,
            "POST",
            pair_route,
            host.enrolled["remote_control_token"],
            body={"manual_code": True},
        )
        assert status == 200
        code = {"manual_pairing_code": pair["manual_pairing_code"], "display_name": "Test device"}
        assert (await http(port, "POST", claim_route, "tok-other", body=code))[0] == 404
        status, device = await http(port, "POST", claim_route, "tok-device", body=code)
        assert status == 200
        status, paired = await http(
            port, "POST", pair_route + "/status", host.enrolled["remote_control_token"], body=code
        )
        assert (status, paired) == (200, {"claimed": True})
        status, devices = await http(port, "GET", environment_url, "tok-owner")
        assert status == 200
        assert [(d["client_id"], d["display_name"]) for d in devices["items"]] == [
            (device["client_id"], "Test device"),
        ]
        assert device["client_token"] not in json.dumps(devices)
        assert (await attach(port, "tok-device", paired_client=device["client_id"]))[0] == 403
        assert (await attach(port, "tok-other", paired_client=device["client_token"]))[0] == 403

        status, _, client = await attach(port, "tok-device", paired_client=device["client_token"])
        assert status == 101
        await client.send({"id": 1, "method": "thread/list", "params": {}})
        assert await recv(client) == {"id": 1, "result": {"m": "thread/list"}}
        await client.send({"id": 2, "method": "remoteControl/pairing/start", "params": {}})
        assert (await recv(client))["error"]["code"] == -32600
        assert all(m.get("method") != "remoteControl/pairing/start" for m in host.seen)

        assert (
            await http(port, "DELETE", environment_url + "/" + device["client_id"], "tok-owner")
        )[0] == 200
        assert await recv(client) is None
        assert (await attach(port, "tok-device", paired_client=device["client_token"]))[0] == 403
        # Leaving the device header out is no way back in: not by naming the host, not by default.
        for bearer in ("tok-device", "tok-owner"):
            assert (await attach(port, bearer, watch=record.server_id))[0] == 403
            assert (await attach(port, bearer))[0] == 418
        assert (await http(port, "GET", environment_url, "tok-owner"))[1]["items"] == []

    run(body, desktop=True)


def test_disabling_the_desktop_disconnects_a_paired_device_and_a_stopped_host_refuses_it():
    async def body(control, accounts, host, record, server, port):
        pair = control.hosts.pair(record, {"manual_code": True})
        signed_in_device = await control.identify("tok-device")
        device = control.hosts.claim(
            signed_in_device, {"manual_pairing_code": pair["manual_pairing_code"]}
        )
        status, _, client = await attach(port, "tok-device", paired_client=device["client_token"])
        assert status == 101
        unclaimed = control.hosts.pair(record, {"manual_code": True})
        await host.close()
        await host.tasks[0]
        assert await recv(client) is None
        assert (await attach(port, "tok-device", paired_client=device["client_token"]))[0] == 403
        assert (
            await http(
                port,
                "POST",
                control_module.relay.CLAIM_PATH,
                "tok-device",
                body={"manual_pairing_code": unclaimed["manual_pairing_code"]},
            )
        )[0] == 404

    run(body, desktop=True)


def test_the_desktop_accepts_every_manual_code_the_relay_issues():
    source = Path(__file__).resolve().parents[1] / "desktop/electron/src/remote-sessions.ts"
    pattern = re.search(r"^export const PAIRING_CODE = /(.+)/i;$", source.read_text(), re.M)
    assert pattern is not None
    accepted = re.compile(pattern[1], re.IGNORECASE)

    async def body(control, accounts, host, record, server, port):
        digits = 0
        for _ in range(200):
            code = control.hosts.pair(record, {"manual_code": True})["manual_pairing_code"]
            digits += any(ch.isdigit() for ch in code)
            # The desktop drops spaces and dashes before the match, as the relay's lookup does.
            assert accepted.fullmatch(re.sub(r"[\s-]", "", code)), code
        assert digits

    run(body, desktop=True)


@pytest.mark.parametrize(
    ("body", "ends", "expected"),
    [
        (b'{"ok": true}', True, (200, {"ok": True})),
        (b"[" * 60_000, True, (200, None)),
        (b"x" * control_module.MAX_BODY, False, "too large"),
    ],
    ids=["small", "too-deep", "endless"],
)
def test_a_watch_answer_is_read_to_a_limit_and_never_raises_on_its_json(
    monkeypatch, body, ends, expected
):
    monkeypatch.setattr(control_module, "ACCOUNTS_TIMEOUT_S", 1.0)

    async def main():
        done = asyncio.Event()

        async def serve(reader, writer):
            await reader.readuntil(b"\r\n\r\n")
            writer.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n" + body)
            if not ends:
                await done.wait()  # an answer over the limit is refused before its end
            writer.close()

        server = await asyncio.start_server(serve, "127.0.0.1", 0)
        control = control_module.ModelGateControl(
            server.sockets[0].getsockname(), None, None, lambda _line: None
        )
        try:
            if isinstance(expected, str):
                with pytest.raises(OSError, match=expected):
                    await control.post("/ragon/v1/control/watch", {})
            else:
                assert await control.post("/ragon/v1/control/watch", {}) == expected
        finally:
            done.set()
            server.close()

    asyncio.run(main())
