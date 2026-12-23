"""Conformance T12 (spec §10.2): the egress audit during T4-T9 sees only the primary.

The app-server runs under `strace -f` while the T4, T6 and T9 scenarios go through the gate. Every
`connect` it makes must be a Unix socket or loopback (the gate's host stands for the primary here; the
box run sets RAGON_CONFORM_PRIMARY_NETS for the primary's own address). A connect anywhere else, a
DNS question included, fails the test and names the address. The mock model must have recorded a turn
(a POST on the Responses route; the launcher's probes are none) and the trace must hold every
connection the mock got, so a trace that missed the turn cannot pass.
The app-server under audit is the `ragon` build (`RAGON_CONFORM_RAGON`): an unmodified Codex does reach
its vendor, which is what the patches close. On a development machine `ragon` also discovers the
fleet's nodes and probes them on port 8000, so this test runs only where `RAGON_CONFORM_HERMETIC_PRIMARY=1`
says the machine is the box's primary (no node discovery, no other network); it is skipped otherwise.
The mock model is the node's model server: the launcher is told so by `DREAMFERENCE_VLLM_HOST`
(tier 1 of specs/DREAMFERENCE_RAGON_NODE.md §6.1, set by `remote_conform.environment`), and the mock
answers its `GET /v1/models`. Without that, the launcher rewrites the model provider to the node's
URL (127.0.0.1:8000 with no node) and the mock sees no request.
Needs RAGON_CONFORM_RAGON, `strace` and that variable (tests/remote_conform.py).
"""

import asyncio
import os
import re
import shutil

import pytest
from remote_conform import binary, session_script
from remote_conform_runs import gated
from test_model_gate_session_ws import quiet, signed_in  # noqa: F401 - fixtures
from test_remote_conform_t6_t7 import command_call, three_clients
from test_remote_conform_t8_t9 import files_and_exec

pytestmark = pytest.mark.installed_binary

CONNECT = re.compile(
    r"connect\(\d+, \{sa_family=(AF_INET6?|AF_UNIX)"
    r"(?:, sin6?_port=htons\((\d+)\))?"
    r'(?:, sin6?_addr=(?:inet_addr|inet_pton\(AF_INET6,) ?\(?"([^"]+)")?'
)


def allowed_nets():
    extra = os.environ.get("RAGON_CONFORM_PRIMARY_NETS", "")
    return {"127.0.0.1", "::1", *[n for n in extra.split(",") if n]}


def connects(trace: str):
    """(family, port, address) of every connect in an strace file."""
    found = []
    for line in trace.splitlines():
        match = CONNECT.search(line)
        if match:
            family, port, address = match.groups()
            found.append((family, int(port) if port else None, address))
    return found


async def one_session(attach, home, model):
    rpc = await attach()
    await session_script(rpc, str(home))


def audit(tmp_path, scenario, name, **kwargs):
    trace = tmp_path / f"{name}.strace"
    prefix = (
        shutil.which("strace"),
        "-f",
        "-qq",
        "-e",
        "trace=connect",
        "-o",
        str(trace),
        "--kill-on-exit",
    )

    async def ported(attach, home, model):
        await scenario(attach, home, model)
        return model.port, len(model.requests), model.connections

    model = asyncio.run(gated(binary("ragon"), tmp_path / name, ported, prefix=prefix, **kwargs))
    return connects(trace.read_text(errors="replace")), *model


@pytest.mark.skipif(not shutil.which("strace"), reason="strace is not installed")
@pytest.mark.skipif(
    os.environ.get("RAGON_CONFORM_HERMETIC_PRIMARY") != "1",
    reason="RAGON_CONFORM_HERMETIC_PRIMARY=1 not set: ragon would probe the fleet from here",
)
@pytest.mark.parametrize("name", ["t4", "t6", "t9"])
def test_t12_the_app_server_connects_only_to_the_primary(tmp_path, quiet, signed_in, name):  # noqa: F811
    (tmp_path / name).mkdir()
    if name == "t6":
        # The command's folder is the gated run's own.
        kwargs = {"items": [[command_call(tmp_path / name / "gated")]], "approval": "on-request"}
        scenario = three_clients
    else:
        kwargs = {}
        scenario = one_session if name == "t4" else files_and_exec
    seen, model_port, turns, connections = audit(tmp_path, scenario, name, **kwargs)
    outside = [c for c in seen if c[0] != "AF_UNIX" and c[2] not in allowed_nets()]
    assert not outside, f"connects beyond the primary: {outside}"
    if name != "t9":
        assert turns, "the mock model recorded no turn"
        traced = sum(c[1] == model_port for c in seen)
        assert traced >= connections, f"the trace holds {traced} of {connections} model connections"


def test_t12_the_mock_model_answers_the_launchers_model_listing_and_is_named_by_env(tmp_path):
    """Runs everywhere: the pieces that make the mock the node's model server."""
    from remote_conform import MockModel, environment

    async def ask(model, head, body=b""):
        reader, writer = await asyncio.open_connection("127.0.0.1", model.port)
        size = str(len(body)).encode()
        writer.write(head + b" HTTP/1.1\r\nHost: x\r\nContent-Length: " + size + b"\r\n\r\n" + body)
        await writer.drain()
        answer = await reader.read()
        writer.close()
        return answer

    async def listing():
        model = await MockModel(items=[[{"type": "message", "id": "scripted"}]]).start()
        try:
            answer = await ask(model, b"GET /v1/models")
            probes = [await ask(model, b"GET " + p) for p in (b"/model_info", b"/metrics")]
            before = list(model.requests)
            return answer, probes, before, await ask(model, b"POST /v1/responses", b"{}")
        finally:
            await model.stop()

    answer, probes, before, turn = asyncio.run(listing())
    assert answer.startswith(b"HTTP/1.1 200") and b'"id": "mock"' in answer
    assert all(p.startswith(b"HTTP/1.1 404") for p in probes), probes
    assert before == [], "a listing or a probe is not a turn"
    assert b'"id": "scripted"' in turn, "the first turn gets the first scripted item"

    async def strays(*heads):
        model = await MockModel().start()
        for head in heads:
            await ask(model, head, b"{}")
        turns = len(model.requests)
        try:
            await model.stop()
        except AssertionError as refused:
            return turns, str(refused)
        return turns, ""

    good = b"POST /v1/responses"
    assert asyncio.run(strays(b"GET /model_info", good)) == (1, "")
    for stray in (b"DELETE /v1/responses", b"GET /v1/responses/r1", b"PUT /x", b"POST /v1/other"):
        turns, refused = asyncio.run(strays(good, stray))
        assert turns == 1 and stray.decode() in refused, (stray, turns, refused)
    assert "DREAMFERENCE_VLLM_HOST" not in environment(tmp_path)
    assert environment(tmp_path, 4242)["DREAMFERENCE_VLLM_HOST"] == "127.0.0.1:4242"
