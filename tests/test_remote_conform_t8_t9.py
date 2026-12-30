"""Conformance T8 and T9 (spec §10.2): overload and slow readers, files and remote exec.

Each scenario runs against an unmodified `codex app-server` on loopback and through the gate to the
same app-server on a Unix socket; the summaries must be equal ("same as on loopback"). T8 floods the
connection with requests and leaves a large answer unread; T9 runs `fs/*`, `command/exec` and
`process/spawn` and compares every answer after ids, times and paths are normalized.
Needs RAGON_CONFORM_CODEX (tests/remote_conform.py). The PTY proof also needs the built
release candidate named by RAGON_CONFORM_RAGON, and so do the stdin cases.
"""

import asyncio
import base64

import pytest
from remote_conform import binary, first_difference, normalize, server_binary
from remote_conform_runs import direct, gated
from test_model_gate_exec_registry import REGISTER, post
from test_model_gate_session_ws import GOOD, quiet, signed_in  # noqa: F401 - fixtures

pytestmark = pytest.mark.installed_binary

OVERLOADED = -32001


def run_both(claim, codex, tmp_path, scenario):
    return (
        asyncio.run(direct(claim, codex, tmp_path, scenario)),
        asyncio.run(gated(codex, tmp_path, scenario)),
    )


async def flood(attach, home, model):
    """T8: 3000 requests sent without reading; a quiet second client is not hurt; every request is answered."""
    noisy = await attach()
    await noisy.initialize()
    quiet_client = await attach()
    await quiet_client.initialize()
    total = 3000
    for index in range(total):
        await noisy.send(
            {"id": 1000 + index, "method": "fs/getMetadata", "params": {"path": str(home)}}
        )
    codes, answered = set(), 0
    while answered < total:
        message = await noisy.read(10)
        if message is None:
            break
        answered += 1
        if "error" in message:
            codes.add(message["error"]["code"])
    still_ok = "result" in await quiet_client.call("fs/getMetadata", {"path": str(home)})
    return {
        "every_request_answered": answered == total,
        "overload_code": sorted(codes),
        "quiet_client_ok": still_ok,
    }


async def unread_answers(attach, home, model):
    """T8: 200 answers of 3 MB are left unread for three seconds; then read. Same outcome as on loopback."""
    (home / "big").write_bytes(b"x" * 3_000_000)
    slow = await attach()
    await slow.initialize()
    other = await attach()
    await other.initialize()
    for index in range(200):
        await slow.send(
            {"id": 2000 + index, "method": "fs/readFile", "params": {"path": str(home / "big")}}
        )
    await asyncio.sleep(3)
    got, closed = 0, False
    try:
        while got < 200:
            if await slow.read(10) is None:
                closed = True
                break
            got += 1
    except (TimeoutError, ConnectionError, asyncio.IncompleteReadError):
        closed = True
    return {
        "answers_read": got,
        "disconnected": closed,
        "other_client_ok": "result" in await other.call("fs/getMetadata", {"path": str(home)}),
    }


def test_t8_a_flood_gets_the_overload_answer_as_on_loopback(claim, tmp_path, quiet, signed_in):  # noqa: F811
    want, got = run_both(claim, server_binary(), tmp_path, flood)
    assert want["overload_code"] == [OVERLOADED], "the flood must overload Codex itself"
    assert got == want, (want, got)


def test_t8_unread_answers_end_as_on_loopback(claim, tmp_path, quiet, signed_in):  # noqa: F811
    want, got = run_both(claim, server_binary(), tmp_path, unread_answers)
    assert got == want, (want, got)
    assert want["other_client_ok"]


async def files_and_exec(attach, home, model):
    """T9: every fs/* method, command/exec (exit code, output, a refused command) and process/spawn."""
    rpc = await attach()
    await rpc.initialize()
    steps = []

    async def call(method, params):
        reply = await rpc.call(method, params)
        steps.append((method, normalize(reply, str(home))))
        return reply

    work = home / "work"
    await call("fs/createDirectory", {"path": str(work / "sub"), "recursive": True})
    data = base64.b64encode(b"hello\nworld\n").decode()
    await call("fs/writeFile", {"path": str(work / "sub" / "a.txt"), "dataBase64": data})
    await call("fs/readFile", {"path": str(work / "sub" / "a.txt")})
    await call("fs/getMetadata", {"path": str(work / "sub" / "a.txt")})
    await call("fs/readDirectory", {"path": str(work / "sub")})
    await call(
        "fs/copy",
        {"sourcePath": str(work / "sub" / "a.txt"), "destinationPath": str(work / "b.txt")},
    )
    await call("fs/readFile", {"path": str(work / "missing")})
    await call("fs/remove", {"path": str(work / "b.txt")})
    await call("fs/readDirectory", {"path": str(work)})
    await call(
        "command/exec",
        {"command": ["sh", "-c", "echo out; echo err >&2; exit 3"], "cwd": str(work)},
    )
    await call("command/exec", {"command": ["cat", "sub/a.txt"], "cwd": str(work)})
    await call("command/exec", {"command": ["/no/such/program"], "cwd": str(work)})
    await call("process/spawn", {"command": ["echo", "spawned"], "cwd": str(work)})
    return steps


def test_t9_files_and_exec_answer_the_same_through_the_front_door(
    claim,
    tmp_path,
    quiet,  # noqa: F811 - imported fixture
    signed_in,  # noqa: F811 - imported fixture
):
    want, got = run_both(claim, server_binary(), tmp_path, files_and_exec)
    methods = [step[0] for step in want]
    assert methods.count("command/exec") == 3 and methods.count("fs/readFile") == 2
    assert first_difference(got, want) is None, first_difference(got, want)
    exec_results = [step[1] for step in want if step[0] == "command/exec"]
    assert (
        exec_results[0]["result"]["exitCode"] == 3 and "out" in exec_results[0]["result"]["stdout"]
    )


async def spawned_pty_sizes(attach, home, _model):
    """Measure a live PTY before and after the resize acknowledgement."""
    rpc = await attach()
    initialized = await rpc.call(
        "initialize",
        {
            "clientInfo": {"name": "pty-conform", "version": "0"},
            "capabilities": {"experimentalApi": True},
        },
    )
    assert "result" in initialized, initialized
    await rpc.send({"method": "initialized"})
    handle = "resize-fixture"
    initial = {"rows": 24, "cols": 80}
    resized = {"rows": 41, "cols": 113}
    reply = await rpc.call(
        "process/spawn",
        {
            "command": ["sh", "-c", "stty -echo && stty size && read -r line && stty size"],
            "cwd": str(home),
            "processHandle": handle,
            "tty": True,
            "size": initial,
            "timeoutMs": 10_000,
        },
    )
    assert reply.get("result") == {}, reply
    while True:
        # A delta may arrive before the spawn reply, and a line may span deltas.
        output = pty_output(rpc, handle)
        if b"\n" in output:
            break
        message = await rpc.read(timeout=5)
        assert message and message.get("method") != "process/exited", message

    missing = await rpc.call(
        "process/resizePty", {"processHandle": "never-spawned", "size": resized}
    )
    assert missing.get("error", {}).get("code") == -32600, missing
    assert "no active process" in missing["error"]["message"], missing
    reply = await rpc.call("process/resizePty", {"processHandle": handle, "size": resized})
    assert reply.get("result") == {}, reply
    reply = await rpc.call(
        "process/writeStdin",
        {"processHandle": handle, "deltaBase64": base64.b64encode(b"measure\n").decode()},
    )
    assert reply.get("result") == {}, reply
    # A fast child can exit before the write acknowledgement.
    exited = next(
        (
            frame
            for direction, frame in rpc.log
            if direction == "in" and frame.get("method") == "process/exited"
        ),
        None,
    )
    if exited is None:
        exited = await rpc.until("process/exited", timeout=5)
    assert exited["params"]["processHandle"] == handle, exited
    assert exited["params"]["exitCode"] == 0, exited
    return pty_output(rpc, handle).splitlines(), missing["error"]


def pty_output(rpc, handle):
    """Join the PTY's stdout deltas without assuming WebSocket chunk boundaries."""
    return b"".join(
        base64.b64decode(frame["params"]["deltaBase64"])
        for direction, frame in rpc.log
        if direction == "in"
        and frame.get("method") == "process/outputDelta"
        and frame["params"]["processHandle"] == handle
        and frame["params"]["stream"] == "stdout"
    )


def test_spawned_pty_resize_matches_the_pinned_server(claim, tmp_path, quiet, signed_in):  # noqa: F811
    reference = server_binary()
    candidate = binary("ragon")
    want = asyncio.run(direct(claim, reference, tmp_path, spawned_pty_sizes))
    got = asyncio.run(gated(candidate, tmp_path, spawned_pty_sizes))
    assert want[0] == [b"24 80", b"41 113"], want
    assert got == want, (want, got)


async def pipe_stdin(attach, home, _model):
    """Write and close the owner's pipe after a second connection is refused."""
    owner = await attach()
    peer = await attach()
    for client in (owner, peer):
        assert "result" in await client.initialize(experimental_api=True)

    handle = {"processHandle": "stdin-echo"}
    spawn = await owner.call(
        "process/spawn",
        {
            **handle,
            "command": ["cat"],
            "cwd": str(home),
            "streamStdin": True,
            "timeoutMs": 10_000,
        },
    )
    assert spawn.get("result") == {}, spawn

    refused = await peer.call(
        "process/writeStdin",
        {**handle, "deltaBase64": base64.b64encode(b"peer\n").decode(), "closeStdin": True},
    )
    assert refused.get("error") == {
        "code": -32600,
        "message": 'no active process for process handle "stdin-echo"',
    }, refused

    payload = "release-stdin-893\nsecond line\n"
    written = await owner.call(
        "process/writeStdin",
        {**handle, "deltaBase64": base64.b64encode(payload.encode()).decode()},
    )
    assert written.get("result") == {}, written
    closed = await owner.call("process/writeStdin", {**handle, "closeStdin": True})
    assert closed.get("result") == {}, closed

    exit_event = next(
        (
            message
            for direction, message in owner.log
            if direction == "in" and message.get("method") == "process/exited"
        ),
        None,
    )
    if exit_event is None:
        exit_event = await owner.until("process/exited")
    exited = exit_event["params"]
    assert exited["processHandle"] == handle["processHandle"]
    assert exited["exitCode"] == 0, exited
    assert exited["stdout"] == payload, exited
    assert exited["stderr"] == "", exited
    assert "result" in await peer.call("fs/getMetadata", {"path": str(home)})
    assert all(
        not message.get("method", "").startswith("process/")
        for direction, message in peer.log
        if direction == "in"
    ), peer.log
    return refused["error"], exited


async def stdin_without_opt_in(attach, home, _model):
    """A default client can still execute a command and cannot use experimental stdin."""
    client = await attach()
    assert "result" in await client.initialize()
    refused = await client.call(
        "process/writeStdin", {"processHandle": "stdin-echo", "closeStdin": True}
    )
    assert refused.get("error") == {
        "code": -32600,
        "message": "process/writeStdin requires experimentalApi capability",
    }, refused
    command = await client.call("command/exec", {"command": ["echo", "legacy"], "cwd": str(home)})
    assert command["result"]["exitCode"] == 0, command
    assert command["result"]["stdout"] == "legacy\n", command


def test_t9_remote_stdin_is_echoed_and_connection_scoped(claim, tmp_path, quiet, signed_in):  # noqa: F811
    want = asyncio.run(direct(claim, server_binary(), tmp_path, pipe_stdin))
    got = asyncio.run(gated(binary("ragon"), tmp_path, pipe_stdin))
    assert got == want, (want, got)


def test_t9_remote_stdin_requires_opt_in(tmp_path, quiet, signed_in):  # noqa: F811
    asyncio.run(gated(binary("ragon"), tmp_path, stdin_without_opt_in))


@pytest.mark.parametrize("enabled", [False, True], ids=["switch-off", "switch-on"])
def test_attach_works_with_the_switch_off_and_the_executor_registry_does_not(
    tmp_path,
    quiet,  # noqa: F811
    signed_in,  # noqa: F811
    enabled,
):
    """`[features] remote_sessions` covers the primary's executor registry, not `ragon --remote`."""

    async def scenario(attach, home, model):
        await pipe_stdin(attach, home, model)
        return await post(attach.port, REGISTER, GOOD, {})

    status, answer = asyncio.run(
        gated(binary("ragon"), tmp_path, scenario, remote_sessions=enabled)
    )
    assert (status == 404) is not enabled, answer
    if not enabled:
        assert answer["error"]["code"] == "not_found"
