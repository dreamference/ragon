"""Conformance T5 (spec §10.2): `ragon --remote` against an unmodified `codex app-server`.

The server is Codex's own listener with a capability token. The non-interactive `--remote`
subcommands (`archive`, `unarchive`, `delete`) and the refusals of `--remote` run once with `codex`
and once with `ragon` as the client; exit codes, messages and the server's resulting thread state
must be equal. (The interactive TUI itself is compared on the box run, which has a terminal.)
Needs RAGON_CONFORM_CODEX and RAGON_CONFORM_RAGON (tests/remote_conform.py).
"""

import asyncio
import re

import pytest
from remote_conform import (
    NOISE,
    MockModel,
    Rpc,
    app_server,
    binary,
    environment,
    optional_binary,
    run,
)
from remote_conform_runs import listens, prepare

pytestmark = pytest.mark.installed_binary

TOKEN = "t5-token"


def clean(text: str, thread: str = "") -> str:
    """The client's output without the launcher's notices and with the program name unified."""
    lines = [
        line
        for line in text.splitlines()
        if not NOISE.match(line) and not line.startswith(("\u2139", "Memories are on"))
    ]
    text = "\n".join(lines).replace(thread, "<id>") if thread else "\n".join(lines)
    text = re.sub(r"\b(ragon|codex)\b", "<program>", text)
    return re.sub(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", "<id>", text)


async def one_client(claim, codex, client, tmp_path, tag):
    """A fresh Codex app-server, one saved thread, then the client's subcommands against it."""
    home = tmp_path / tag
    model = await MockModel().start()
    prepare(home, model.port, "never")
    (tmp_path / f"{tag}-token").write_text(TOKEN, encoding="utf-8")
    port = claim()
    remote = ["--remote", f"ws://127.0.0.1:{port}", "--remote-auth-token-env", "CONFORM_T5_TOKEN"]
    transcript = []

    async def client_run(*args):
        env_home = tmp_path / f"{tag}-client"
        env_home.mkdir(exist_ok=True)
        environment_for = environment(env_home)
        environment_for["CONFORM_T5_TOKEN"] = TOKEN
        import subprocess

        def go():
            done = subprocess.run(
                [client, *args], env=environment_for, stdin=subprocess.DEVNULL, capture_output=True,
                text=True, timeout=60, check=False,
            )  # fmt: skip
            return done.returncode, done.stdout + done.stderr

        return await asyncio.to_thread(go)

    try:
        with app_server(
            codex, home, "--listen", f"ws://127.0.0.1:{port}", "--ws-auth", "capability-token",
            "--ws-token-file", str(tmp_path / f"{tag}-token"), wait_for=lambda: listens(port),
            model_port=model.port,
        ):  # fmt: skip
            rpc = await Rpc.attach(port, TOKEN)
            await rpc.initialize()
            thread = (await rpc.call("thread/start", {"cwd": str(home)}))["result"]["thread"]["id"]
            await rpc.call(
                "turn/start",
                {
                    "threadId": thread,
                    "input": [{"type": "text", "text": "hi", "text_elements": []}],
                },
            )
            await rpc.until("turn/completed")
            for step in ("archive", "unarchive", "archive", "delete"):
                extra = ["--force"] if step == "delete" else []
                code, out = await client_run(step, thread, *remote, *extra)
                listed = await rpc.call("thread/list", {"archived": step == "archive"})
                present = any(t["id"] == thread for t in listed["result"]["data"])
                transcript.append((step, code, clean(out, thread), present))
            await rpc.close()
    finally:
        await model.stop()
    return transcript


def test_t5_remote_subcommands_agree_with_codex_as_client(claim, tmp_path):
    ragon = binary("ragon")
    codex = optional_binary("codex")
    got = asyncio.run(one_client(claim, codex or ragon, ragon, tmp_path, "ragon"))
    assert [row[0] for row in got] == ["archive", "unarchive", "archive", "delete"], got
    assert [row[1] for row in got] == [0, 0, 0, 0], got
    assert [row[3] for row in got] == [True, True, True, False], got
    if codex is not None:
        want = asyncio.run(one_client(claim, codex, codex, tmp_path, "codex"))
        assert got == want


def test_t5_a_wrong_token_and_a_refused_subcommand_read_the_same(claim, tmp_path):
    ragon = binary("ragon")
    codex = optional_binary("codex")
    model = asyncio.run(MockModel().start())
    port = claim()
    for tag in ("a", "b"):
        (tmp_path / tag).mkdir()
    cases = [
        (
            [
                "archive",
                "11111111-2222-3333-4444-555555555555",
                "--remote",
                f"ws://127.0.0.1:{port}",
            ],
            "failed to connect to remote app server",
        ),
        (
            ["exec", "--remote", f"ws://127.0.0.1:{port}", "hi"],
            "unexpected argument '--remote'",
        ),
    ]
    try:
        for case, needle in cases:
            got = run(ragon, case, tmp_path / "b", model_port=model.port)
            assert got[0] != 0, (case, got)
            assert needle in got[1], (case, needle, got)
            if codex is not None:
                want = run(codex, case, tmp_path / "a", model_port=model.port)
                assert want[0] != 0
                assert (got[0], clean(got[1])) == (want[0], clean(want[1])), case
    finally:
        asyncio.run(model.stop())
