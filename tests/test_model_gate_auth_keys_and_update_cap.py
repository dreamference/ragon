"""The gate's key-set re-read on an unknown key id, and the cap on the update-switch answer."""

import asyncio
import base64
import json

import pytest

from dreamference.vllm_server import model_gate_auth
from dreamference.vllm_server.model_gate_auth import CACHE_TTL_S, UPDATE_PATH, ModelGateAuth


def jwt_with(header: object) -> str:
    raw = base64.urlsafe_b64encode(json.dumps(header).encode()).decode().rstrip("=")
    return f"{raw}.e30.sig"


@pytest.mark.parametrize(
    ("token", "expected"),
    [
        (jwt_with({"kid": "k1"}), "k1"),
        (jwt_with({"alg": "RS256"}), None),
        (jwt_with({"kid": 7}), None),
        (jwt_with({"kid": "é"}), None),
        (jwt_with({"kid": "k" * 65}), None),
        (jwt_with(["kid"]), None),
        ("not-a-jwt", None),
        ("", None),
    ],
)
def test_token_kid_accepts_only_a_short_ascii_string(token, expected):
    assert ModelGateAuth.token_kid(token) == expected


DEEP = "[" * 200_000  # nested past what the JSON decoder follows


def test_a_token_nested_too_deep_is_no_token():
    part = base64.urlsafe_b64encode(DEEP.encode()).decode().rstrip("=")
    good = jwt_with({"alg": "RS256"}).split(".")[0]
    assert ModelGateAuth.token_kid(f"{part}.e30.sig") is None
    for parts in ([part, "e30", "c2ln"], [good, part, "c2ln"]):
        assert ModelGateAuth.decode_jwt(parts, "https://accounts", 0.0) is None


def test_a_state_file_nested_too_deep_is_no_crash_and_keeps_the_check(tmp_path):
    auth = ModelGateAuth(str(tmp_path), ("127.0.0.1", 1))
    for name, key, read, damaged in (
        # The last value read (ragon-tracker#2307).
        (model_gate_auth.AUTH_FILE, "enforce", auth.enforce, True),
        (model_gate_auth.NODE_FILE, "secondary", auth.forwarding, False),
    ):
        (tmp_path / name).write_text(json.dumps({key: True}))
        assert read() is True
        (tmp_path / name).write_text(f'{{"{key}": true, "x": {DEEP}')
        assert read() is damaged


class Fetcher:
    """Stands in for `fetch`: records targets, answers a key set and an issuer."""

    def __init__(self, kids):
        self.kids = kids
        self.targets: list[str] = []

    async def __call__(self, target, bearer=None):
        self.targets.append(target)
        if target.startswith("/.well-known/jwks.json"):
            return 200, {"keys": [{"kid": k} for k in self.kids]}
        return 200, {"issuer": "https://accounts"}


def make(kids, monkeypatch, clock):
    auth = ModelGateAuth("/nonexistent", ("127.0.0.1", 1))
    fetcher = Fetcher(kids)
    monkeypatch.setattr(auth, "fetch", fetcher)
    monkeypatch.setattr(model_gate_auth.time, "monotonic", lambda: clock[0])
    return auth, fetcher


def test_an_unknown_key_id_re_reads_inside_the_cache_naming_the_id_once_a_minute(monkeypatch):
    clock = [1000.0]
    auth, fetcher = make(["old"], monkeypatch, clock)
    asyncio.run(auth.keys(jwt_with({"kid": "old"})))
    assert fetcher.targets[0] == "/.well-known/jwks.json"  # the first read is ordinary
    fetcher.targets.clear()
    asyncio.run(auth.keys(jwt_with({"kid": "old"})))
    assert fetcher.targets == []  # a held id is served from the cache
    fetcher.kids = ["old", "new"]
    clock[0] += 1
    asyncio.run(auth.keys(jwt_with({"kid": "new"})))
    assert fetcher.targets[0] == "/.well-known/jwks.json?kid=new"
    fetcher.targets.clear()
    clock[0] += 1
    asyncio.run(auth.keys(jwt_with({"kid": "made-up"})))  # within a minute of the last such read
    assert fetcher.targets == []
    clock[0] += CACHE_TTL_S
    asyncio.run(auth.keys(jwt_with({"kid": "a b&c"})))
    assert fetcher.targets[0] == "/.well-known/jwks.json?kid=a%20b%26c"


def test_the_first_read_never_names_a_key_id(monkeypatch):
    auth, fetcher = make(["k1"], monkeypatch, [5.0])
    asyncio.run(auth.keys(jwt_with({"kid": "k1"})))
    assert fetcher.targets == ["/.well-known/jwks.json", "/.well-known/openid-configuration"]


def test_a_missing_issuer_means_the_accounts_service_has_no_keys(monkeypatch):
    auth, _fetcher = make(["k1"], monkeypatch, [5.0])

    async def no_issuer(target, bearer=None):
        return (200, {"keys": []}) if "jwks" in target else (200, {})

    monkeypatch.setattr(auth, "fetch", no_issuer)
    with pytest.raises(OSError, match="no keys"):
        asyncio.run(auth.keys())
    assert auth.jwks is None


def serve_once(payload: bytes):
    async def run(target):
        async def handle(reader, writer):
            await reader.readuntil(b"\r\n\r\n")
            writer.write(payload)
            await writer.drain()
            writer.close()

        server = await asyncio.start_server(handle, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        async with server:
            return await ModelGateAuth("/x", ("127.0.0.1", port)).fetch(target)

    return run


def test_the_update_switch_answer_is_read_when_small():
    body = b'{"enabled": true}'
    head = b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body)
    status, parsed = asyncio.run(serve_once(head + body)(UPDATE_PATH))
    assert (status, parsed) == (200, {"enabled": True})


def test_an_update_switch_answer_over_8k_is_refused():
    big = b"HTTP/1.1 200 OK\r\n\r\n" + b"x" * 9000
    with pytest.raises(OSError, match="too large"):
        asyncio.run(serve_once(big)(UPDATE_PATH))


def test_other_paths_are_not_capped_at_8k():
    body = json.dumps({"pad": "x" * 9000}).encode()
    status, parsed = asyncio.run(serve_once(b"HTTP/1.1 200 OK\r\n\r\n" + body)("/other"))
    assert status == 200 and len(parsed["pad"]) == 9000


@pytest.mark.parametrize("path", ["/oauth/userinfo", "/.well-known/jwks.json"])
def test_an_answer_over_the_accounts_limit_is_refused_as_an_unreachable_service(path):
    big = b"HTTP/1.1 200 OK\r\n\r\n" + b"x" * (600 * 1024)
    with pytest.raises(OSError, match="too large"):
        asyncio.run(serve_once(big)(path))


@pytest.mark.parametrize(
    ("path", "limit"),
    [(UPDATE_PATH, 8192), ("/oauth/userinfo", 512 * 1024), ("/.well-known/jwks.json", 512 * 1024)],
)
def test_an_answer_over_its_limit_is_refused_while_the_service_holds_the_connection_open(
    path, limit
):
    head = b"HTTP/1.1 200 OK\r\n\r\n"
    full = head + b"null".rjust(limit - len(head))
    assert asyncio.run(serve_once(full)(path)) == (200, None), "the limit itself is taken"

    async def go():
        done, left = asyncio.Event(), asyncio.Event()

        async def handle(reader, writer):
            await reader.readuntil(b"\r\n\r\n")
            writer.write(full + b" ")
            await reader.read()  # the gate hangs up first
            left.set()
            await done.wait()
            writer.close()

        server = await asyncio.start_server(handle, "127.0.0.1", 0)
        try:
            auth = ModelGateAuth("/x", server.sockets[0].getsockname())
            with pytest.raises(OSError, match="too large"):  # not "timed out"
                await auth.fetch(path)
            await asyncio.wait_for(left.wait(), 5)
        finally:
            done.set()
            server.close()

    asyncio.run(go())


def test_an_answer_nested_too_deep_is_no_document_not_a_crash():
    deep = b"[" * 200_000
    assert asyncio.run(serve_once(b"HTTP/1.1 200 OK\r\n\r\n" + deep)("/oauth/userinfo")) == (
        200,
        None,
    )
