"""Conformance T2 and T10 (spec §10.2): `ragon` and the front door answer as an unmodified `codex`.

T2: the flags of `app-server` (`--listen`, `--ws-auth` and its sub-flags) accept and refuse the same
values with the same messages and exit codes in both binaries. T10: Origin 403, a bad bearer 401,
`/readyz` and `/healthz` answer on the gate exactly as on Codex's own capability-token listener.
Both need the binaries named by `RAGON_CONFORM_CODEX` and `RAGON_CONFORM_RAGON` (tests/remote_conform.py).
"""

import asyncio

import pytest
from remote_conform import app_server, binary, first_difference, free_port, http, run, status_line
from test_model_gate_session_ws import GOOD, quiet, signed_in, with_gate  # noqa: F401 - the fixtures

pytestmark = pytest.mark.installed_binary

FLAG_CASES = [
    ["--listen", "bogus://x"],
    ["--listen", "ws://not-an-address"],
    ["--listen", "ws://127.0.0.1:0", "--ws-auth", "capability-token"],
    ["--listen", "ws://127.0.0.1:0", "--ws-auth", "signed-bearer-token"],
    ["--listen", "ws://127.0.0.1:0", "--ws-auth", "nope"],
    ["--listen", "ws://127.0.0.1:0", "--ws-token-file", "relative/path"],
    ["--listen", "ws://127.0.0.1:0", "--ws-auth", "capability-token", "--ws-token-sha256", "xyz"],
    ["--listen", "stdio://", "--ws-auth", "signed-bearer-token"],
    ["--ws-issuer", "x"],
]


@pytest.mark.parametrize("flags", FLAG_CASES, ids=lambda f: " ".join(f))
def test_t2_app_server_flags_are_refused_with_codexs_message(tmp_path, flags):
    codex, ragon = binary("codex"), binary("ragon")
    (tmp_path / "a").mkdir()
    (tmp_path / "b").mkdir()
    expected = run(codex, ["app-server", *flags], tmp_path / "a")
    got = run(ragon, ["app-server", *flags], tmp_path / "b")
    assert expected[0] != 0, "the case must be one Codex refuses"
    assert got == expected


def test_t2_the_remote_flag_checks_match(tmp_path):
    codex, ragon = binary("codex"), binary("ragon")
    cases = [
        ["--remote", "ftp://127.0.0.1:1"],
        ["--remote", "ws://127.0.0.1:1", "--remote-auth-token-env", "NOT_SET_ANYWHERE"],
        ["--remote", "ws://example.invalid:1", "--remote-auth-token-env", "PATH"],
        ["--remote-auth-token-env", "PATH"],
    ]
    for index, case in enumerate(cases):
        (tmp_path / f"a{index}").mkdir()
        (tmp_path / f"b{index}").mkdir()
        expected = run(codex, case, tmp_path / f"a{index}", timeout=20)
        got = run(ragon, case, tmp_path / f"b{index}", timeout=20)
        assert got == expected, case


REQUESTS = {
    "readyz": b"GET /readyz HTTP/1.1\r\nHost: x\r\n\r\n",
    "healthz": b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n",
    "health with origin": b"GET /healthz HTTP/1.1\r\nHost: x\r\nOrigin: https://evil\r\n\r\n",
    "upgrade with origin": (
        b"GET / HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
        b"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        b"Origin: https://evil\r\nAuthorization: Bearer %s\r\n\r\n"
    ),
    "upgrade with a bad bearer": (
        b"GET / HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
        b"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        b"Authorization: Bearer wrong\r\n\r\n"
    ),
    "upgrade with no bearer": (
        b"GET / HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
        b"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    ),
}


def test_t10_the_front_door_answers_as_codexs_own_listener(tmp_path, quiet, signed_in):  # noqa: F811
    codex = binary("codex")
    token = "capability-token-for-the-test"
    (tmp_path / "ws-token").write_text(token, encoding="utf-8")
    port = free_port()
    listening = lambda: _listens(port)  # noqa: E731
    requests = {k: v.replace(b"%s", GOOD.encode()) for k, v in REQUESTS.items()}

    async def ask(target):
        return {name: status_line(await http(target, raw)) for name, raw in requests.items()}

    with app_server(
        codex,
        tmp_path / "home",
        "--listen",
        f"ws://127.0.0.1:{port}",
        "--ws-auth",
        "capability-token",
        "--ws-token-file",
        str(tmp_path / "ws-token"),
        wait_for=listening,
    ):
        codex_answers = asyncio.run(ask(port))

    async def against_gate(gate_port, app):
        return await ask(gate_port)

    gate_dir = tmp_path / "gate"
    gate_dir.mkdir()
    gate_answers = asyncio.run(with_gate(gate_dir, against_gate))
    for name in REQUESTS:
        if name == "upgrade with a bad bearer" or name == "upgrade with no bearer":
            # Both refuse with 401; the point is the status, not the reason text.
            assert gate_answers[name].split()[1] == codex_answers[name].split()[1] == "401", name
        elif name == "upgrade with origin":
            # Codex checks Origin before the credential, as the gate does.
            assert gate_answers[name].split()[1] == codex_answers[name].split()[1] == "403", name
        else:
            assert gate_answers[name] == codex_answers[name], name


def _listens(port: int) -> bool:
    import socket

    with socket.socket() as probe:
        probe.settimeout(0.2)
        return probe.connect_ex(("127.0.0.1", port)) == 0


# -- T4: the same script through the front door and straight to Codex -------------------------------


def _ws_listen(port):
    return lambda: _listens(port)


async def _direct_run(codex, tmp_path):
    """The script against an unmodified `codex app-server` on loopback with a capability token."""
    from remote_conform import MockModel, Rpc, normalize, session_script, write_config

    home = tmp_path / "direct"
    model = await MockModel().start()
    write_config(home, model.port)
    (tmp_path / "ws-token").write_text("direct-token", encoding="utf-8")
    port = free_port()
    try:
        with app_server(
            codex, home, "--listen", f"ws://127.0.0.1:{port}", "--ws-auth", "capability-token",
            "--ws-token-file", str(tmp_path / "ws-token"), wait_for=_ws_listen(port),
        ):  # fmt: skip
            rpc = await Rpc.attach(port, "direct-token")
            out = await session_script(rpc, str(home))
            await rpc.close()
    finally:
        await model.stop()
    return normalize(out, str(home))


async def _gate_run(codex, tmp_path, script=None):
    """The script through the gate: a ws attach with the gate's bearer, carried to the app-server's socket."""
    from remote_conform import MockModel, Rpc, normalize, session_script, write_config

    home = tmp_path / "gated"
    model = await MockModel().start()
    write_config(home, model.port)
    sock = tmp_path / "gated.sock"

    async def through(port, _app):
        rpc = await Rpc.attach(port, GOOD)
        out = await (script or session_script)(rpc, str(home))
        await rpc.close()
        return out

    try:
        with app_server(codex, home, "--listen", f"unix://{sock}", wait_for=sock.exists):
            out = await with_gate(tmp_path / "gate", through, app_socket=str(sock))
    finally:
        await model.stop()
    return normalize(out, str(home))


def test_t4_the_front_door_carries_the_session_script_as_codex_does(tmp_path, quiet, signed_in):  # noqa: F811
    codex = binary("codex")
    (tmp_path / "gate").mkdir()
    direct = asyncio.run(_direct_run(codex, tmp_path))
    gated = asyncio.run(_gate_run(codex, tmp_path))
    methods = [step[0] for step in gated[0]]
    assert (
        methods[:3] == ["thread/start", "turn/start", "thread/list"]
        and "turn/completed" in gated[1]
    )
    assert all("error" not in step[1] for step in gated[0] if step[0] != "no/such/method")
    assert first_difference(gated[0], direct[0]) is None, first_difference(gated[0], direct[0])
    # The app-server sends `thread/status/changed` from a watcher of its own: where it falls among the
    # other notifications differs between two runs of one server. Only that place is free: each thread
    # must go through the same statuses in both streams, and a busy thread must become idle, or a
    # remote client would show it as working for ever. The rest is compared in order.
    assert gated[2] == direct[2], first_difference(gated[2], direct[2])
    kinds = [status["type"] for status in gated[2]["thread/start"]]
    assert "active" in kinds, kinds
    for index, kind in enumerate(kinds):
        assert kind != "active" or "idle" in kinds[index + 1 :], ("busy, never idle", kinds)
    got, want = ([n for n in run if n != "thread/status/changed"] for run in (gated[1], direct[1]))
    assert got == want, first_difference(gated[1], direct[1])
