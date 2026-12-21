"""The gate binds X-Ragon-Share-Scope to the authenticated caller (specs/DREAMFERENCE_AUTH.md §10)."""

import asyncio

from dreamference.vllm_server.model_gate_service import ModelGateService

KEY = b'{"prompt_cache_key": "thread-1"}'


def head(scope: str | None, extra: str = "") -> bytes:
    lines = ["POST /v1/responses HTTP/1.1", "Host: gate", "Content-Type: application/json"]
    if scope is not None:
        lines.append(f"X-Ragon-Share-Scope: {scope}")
    if extra:
        lines.append(extra)
    return ("\r\n".join(lines) + "\r\n\r\n").encode()


def forwarded(user: str, request: bytes, credentialed: bool | None = None) -> list[bytes]:
    """What `admit` hands on to the engine step for a request the check let through as `user`."""
    gate = object.__new__(ModelGateService)
    seen: list[bytes] = []

    async def divert(*args):
        return False

    async def authenticate(*args):
        return user, (user not in ("", "-") if credentialed is None else credentialed)

    async def adapter_request(reader, writer, req, framing):
        seen.append(req[2])
        return req[2], None, None

    gate.divert = divert  # type: ignore[method-assign]
    gate.authenticate = authenticate  # type: ignore[method-assign]
    gate.adapter_request = adapter_request  # type: ignore[method-assign]
    parsed = ModelGateService.parse_head(request)
    assert parsed is not None
    method, path, headers = parsed
    ctx = ({}, ("none", 0))
    asyncio.run(gate.admit(None, None, (method, path, "peer", request, headers), ctx))  # type: ignore[arg-type]
    return [
        line for line in seen[0].split(b"\r\n") if line.lower().startswith(b"x-ragon-share-scope")
    ]


def test_two_callers_with_the_same_scope_and_key_get_different_scopes():
    a = forwarded("alice", head("same-scope"))
    b = forwarded("bob", head("same-scope"))
    assert len(a) == len(b) == 1
    assert a != b
    assert b"same-scope" not in a[0] + b[0]


def test_one_caller_keeps_two_repository_scopes_distinct_and_stable():
    one = forwarded("alice", head("repo-one"))
    two = forwarded("alice", head("repo-two"))
    assert one != two
    assert one == forwarded("alice", head("repo-one"))


def test_an_unauthenticated_request_is_unchanged():
    request = head("client-scope")
    assert ModelGateService.scope_head(request, "-", False) == request
    assert ModelGateService.scope_head(request, "", False) == request
    assert forwarded("-", request) == [b"X-Ragon-Share-Scope: client-scope"]


def test_a_forged_header_from_one_caller_cannot_reach_another_callers_scope():
    victim = forwarded("bob", head("repo"))[0]
    value = victim.split(b": ")[1].decode()
    # Alice sends Bob's derived value, and duplicates of the header, hoping to be placed in it.
    forged = forwarded("alice", head(value, "x-ragon-share-scope: " + value))
    assert len(forged) == 1
    assert forged[0] != victim
    assert forwarded("alice", head(None)) != forwarded("bob", head(None))


def test_an_account_named_like_the_no_credential_sentinel_still_gets_a_derived_scope():
    victim = forwarded("bob", head("repo"))[0].split(b": ")[1].decode()
    dash = forwarded("-", head(victim), credentialed=True)
    assert len(dash) == 1
    assert dash != forwarded("bob", head("repo"))
    assert victim.encode() not in dash[0]
    assert forwarded("-", head("x"), credentialed=False) == [b"X-Ragon-Share-Scope: x"]
