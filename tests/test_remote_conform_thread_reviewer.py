"""A chat once used with "Approve for me" asks the user again wherever Ragon's restricted reviewer is absent.

The app-server saves a chat's reviewer and restores it on resume. The built `ragon app-server` is stopped and
started again here, as when the desktop's switch is turned off, or when `ragon web`, a phone bridge or a terminal
opens the chat: none of them sets RAGON_DESKTOP_APPROVAL_REVIEW. The model then asks to run a command outside the
sandbox. Needs RAGON_CONFORM_RAGON (tests/remote_conform.py).
"""

import asyncio

import pytest
from remote_conform import MockModel, Rpc, app_server, binary
from remote_conform_runs import listens, prepare
from test_remote_conform_t6_t7 import APPROVAL, command_call

pytestmark = pytest.mark.installed_binary


async def turn(rpc, thread: str, **params) -> dict | None:
    """One turn. The approval the user was asked for (answered with yes), or None when nobody asked."""
    text = [{"type": "text", "text": "go", "text_elements": []}]
    reply = await rpc.call("turn/start", {"threadId": thread, "input": text, **params})
    assert "error" not in reply, reply
    asked = None
    while True:
        message = await rpc.read(60)
        assert message is not None, "the app-server closed the connection"
        if message.get("method") == APPROVAL:
            asked = message["params"]
            await rpc.send({"id": message["id"], "result": {"decision": "accept"}})
        if message.get("method") == "turn/completed":
            return asked


async def reopened_chat(
    claim, ragon: str, tmp_path, config: str
) -> tuple[str, dict | None, int, bool]:
    """(reviewer after the resume, the approval asked for, model requests of that turn, command ran)."""
    home = tmp_path / "home"
    done = {"type": "message", "role": "assistant", "id": "m0"}
    done["content"] = [{"type": "output_text", "text": "pong"}]
    model = await MockModel(items=[[done], [command_call(home)]]).start()
    prepare(home, model.port, "on-request")
    file = home / "codex" / "config.toml"
    file.write_text(config + file.read_text(encoding="utf-8"), encoding="utf-8")
    token = tmp_path / "token"
    token.write_text("secret", encoding="utf-8")

    async def session(body):
        port = claim()
        listen = ("--listen", f"ws://127.0.0.1:{port}", "--ws-auth", "capability-token")
        with app_server(
            ragon, home, *listen, "--ws-token-file", str(token),
            wait_for=lambda: listens(port), timeout=60, model_port=model.port,
        ):  # fmt: skip
            rpc = await Rpc.attach(port, "secret")
            try:
                await rpc.initialize()
                return await body(rpc)
            finally:
                await rpc.close()

    async def first(rpc):
        thread = (await rpc.call("thread/start", {"cwd": str(home)}))["result"]["thread"]["id"]
        assert await turn(rpc, thread, approvalsReviewer="auto_review") is None
        return thread

    async def second(rpc):
        resumed = (await rpc.call("thread/resume", {"threadId": thread}))["result"]
        before = len(model.requests)
        asked = await turn(rpc, thread)
        return resumed["approvalsReviewer"], asked, len(model.requests) - before

    try:
        thread = await session(first)
        reviewer, asked, requests = await session(second)
        return reviewer, asked, requests, (home / "out.txt").exists()
    finally:
        await model.stop()


def test_a_chat_left_in_approve_for_me_asks_the_user_on_its_first_turn(claim, tmp_path):
    reviewer, asked, requests, ran = asyncio.run(
        reopened_chat(claim, binary("ragon"), tmp_path, "")
    )
    # The server did restore the automatic reviewer, so the question below is not the ordinary one.
    assert reviewer in ("auto_review", "guardian_subagent")
    assert asked is not None and asked["itemId"] == "c1", "nobody asked the user"
    # The command call and the answer after it; a review would add its own request.
    assert (requests, ran) == (2, True)


def test_the_automatic_reviewer_from_the_users_own_configuration_is_kept(claim, tmp_path):
    own = 'approvals_reviewer = "auto_review"\n'
    reviewer, asked, requests, _ = asyncio.run(reopened_chat(claim, binary("ragon"), tmp_path, own))
    assert reviewer in ("auto_review", "guardian_subagent")
    assert asked is None and requests > 2
