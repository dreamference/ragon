"""Runs one multi-client scenario twice for the conformance tests: against Codex and through the gate.

`scenario(attach, home, model)` is a coroutine: `attach()` opens one more client (a fresh WebSocket
attach, not yet initialized) and `home` is the folder the app-server works in. It returns anything
JSON-like; `direct` runs it against an unmodified `codex app-server` on loopback with a capability
token and `gated` runs it against the same app-server on a Unix socket behind the gate.
"""

import json
import shutil
import socket

from remote_conform import MockModel, Rpc, app_server, free_port, short_socket_dir, write_config
from test_model_gate_session_ws import GOOD, with_gate

from dreamference.vllm_server.model_gate_exec_registry import FEATURE_FILE


def listens(port: int) -> bool:
    with socket.socket() as probe:
        probe.settimeout(0.2)
        return probe.connect_ex(("127.0.0.1", port)) == 0


def prepare(home, model_port: int, approval: str) -> None:
    write_config(home, model_port)
    config = home / "codex" / "config.toml"
    config.write_text(
        config.read_text().replace('approval_policy = "never"', f'approval_policy = "{approval}"')
    )


async def direct(codex, tmp_path, scenario, items=None, approval="never"):
    home = tmp_path / "direct"
    model = await MockModel(items=items).start()
    prepare(home, model.port, approval)
    token_file = tmp_path / "direct-token"
    token_file.write_text("direct-token", encoding="utf-8")
    port = free_port()
    clients: list[Rpc] = []

    async def attach():
        rpc = await Rpc.attach(port, "direct-token")
        clients.append(rpc)
        return rpc

    try:
        with app_server(
            codex, home, "--listen", f"ws://127.0.0.1:{port}", "--ws-auth", "capability-token",
            "--ws-token-file", str(token_file), wait_for=lambda: listens(port),
            model_port=model.port,
        ):  # fmt: skip
            return await scenario(attach, home, model)
    finally:
        for rpc in clients:
            await rpc.close()
        await model.stop()


def set_remote_sessions(home, state, enabled: bool) -> None:
    """`[features] remote_sessions` for the app-server in `home` and for a primary's gate in `state`."""
    config = home / "codex" / "config.toml"
    line = f"[features]\nremote_sessions = {json.dumps(enabled)}\n"
    config.write_text(config.read_text().replace("[features]\n", line))
    state.mkdir(parents=True, exist_ok=True)
    (state / FEATURE_FILE).write_text(json.dumps({"remote_sessions": enabled}))
    (state / "placement.json").write_text(json.dumps({"node_id": "primary", "role": "primary"}))


async def gated(  # noqa: PLR0913 - one option for each thing a scenario can vary
    codex, tmp_path, scenario, items=None, approval="never", prefix=(), remote_sessions=None
):
    """`remote_sessions` sets the switch on both sides; `attach.port` is the gate's own port."""
    home = tmp_path / "gated"
    model = await MockModel(items=items).start()
    prepare(home, model.port, approval)
    if remote_sessions is not None:
        set_remote_sessions(home, tmp_path / "gate" / "state", remote_sessions)
    # Ragon's app-server wants a private parent folder for its socket (0700), as Codex's daemon does.
    sock_dir = short_socket_dir()
    sock = sock_dir / "g.sock"
    (tmp_path / "gate").mkdir(exist_ok=True)
    clients: list[Rpc] = []

    async def body(port, _app):
        async def attach():
            rpc = await Rpc.attach(port, GOOD)
            clients.append(rpc)
            return rpc

        attach.port = port
        return await scenario(attach, home, model)

    try:
        with app_server(
            codex,
            home,
            "--listen",
            f"unix://{sock}",
            wait_for=sock.exists,
            prefix=prefix,
            model_port=model.port,
        ):
            return await with_gate(tmp_path / "gate", body, app_socket=str(sock))
    finally:
        shutil.rmtree(sock_dir, ignore_errors=True)
        for rpc in clients:
            await rpc.close()
        await model.stop()
