"""Conformance T8 and T9 (spec §10.2): overload and slow readers, files and remote exec.

Each scenario runs against an unmodified `codex app-server` on loopback and through the gate to the
same app-server on a Unix socket; the summaries must be equal ("same as on loopback"). T8 floods the
connection with requests and leaves a large answer unread; T9 runs `fs/*`, `command/exec` and
`process/spawn` and compares every answer after ids, times and paths are normalized.
Needs RAGON_CONFORM_CODEX (tests/remote_conform.py).
"""

import asyncio
import base64

import pytest
from remote_conform import binary, first_difference, normalize
from remote_conform_runs import direct, gated
from test_model_gate_session_ws import quiet, signed_in  # noqa: F401 - fixtures

pytestmark = pytest.mark.installed_binary

OVERLOADED = -32001


def run_both(codex, tmp_path, scenario):
    return (
        asyncio.run(direct(codex, tmp_path, scenario)),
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


def test_t8_a_flood_gets_the_overload_answer_as_on_loopback(tmp_path, quiet, signed_in):  # noqa: F811
    want, got = run_both(binary("codex"), tmp_path, flood)
    assert want["overload_code"] == [OVERLOADED], "the flood must overload Codex itself"
    assert got == want, (want, got)


def test_t8_unread_answers_end_as_on_loopback(tmp_path, quiet, signed_in):  # noqa: F811
    want, got = run_both(binary("codex"), tmp_path, unread_answers)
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


def test_t9_files_and_exec_answer_the_same_through_the_front_door(tmp_path, quiet, signed_in):  # noqa: F811
    want, got = run_both(binary("codex"), tmp_path, files_and_exec)
    methods = [step[0] for step in want]
    assert methods.count("command/exec") == 3 and methods.count("fs/readFile") == 2
    assert first_difference(got, want) is None, first_difference(got, want)
    exec_results = [step[1] for step in want if step[0] == "command/exec"]
    assert (
        exec_results[0]["result"]["exitCode"] == 3 and "out" in exec_results[0]["result"]["stdout"]
    )
