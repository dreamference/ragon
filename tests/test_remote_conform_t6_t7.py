"""Conformance T6 and T7 (spec §10.2): several clients on one thread, and reconnect.

The same scenario runs against an unmodified `codex app-server` on loopback and through the gate to
the same app-server on a Unix socket; the two summaries must be equal, and each must show what the
spec asks for. A model turn that calls a shell command needing approval is served by the mock model.
Needs RAGON_CONFORM_CODEX (tests/remote_conform.py).
"""

import asyncio
import functools
import json

import pytest
from remote_conform import server_binary
from test_model_gate_session_ws import quiet, signed_in  # noqa: F401 - fixtures

pytestmark = pytest.mark.installed_binary

APPROVAL = "item/commandExecution/requestApproval"


def command_call(home):
    return {
        "type": "function_call",
        "name": "exec_command",
        "call_id": "c1",
        "arguments": json.dumps(
            {
                "cmd": "echo hi > out.txt",
                "workdir": str(home),
                "sandbox_permissions": "require_escalated",
                "justification": "test",
            }
        ),
    }


async def three_clients(attach, home, model):
    """T6: three clients on one thread; the second answers the approval, the first answers late."""
    first = await attach()
    await first.initialize()
    thread = (await first.call("thread/start", {"cwd": str(home)}))["result"]["thread"]["id"]
    await first.call(
        "turn/start",
        {"threadId": thread, "input": [{"type": "text", "text": "go", "text_elements": []}]},
    )
    asked = {"first": (await first.until(APPROVAL))["id"]}
    # Two more clients join the running turn; the pending approval is replayed to each.
    second, third = await attach(), await attach()
    for rpc in (second, third):
        await rpc.initialize()
        reply = await rpc.call("thread/resume", {"threadId": thread})
        assert "error" not in reply, reply
    for name, rpc in (("second", second), ("third", third)):
        asked[name] = (await rpc.until(APPROVAL))["id"]
    await second.send({"id": asked["second"], "result": {"decision": "accept"}})
    resolved = {}
    for name, rpc in (("first", first), ("second", second), ("third", third)):
        resolved[name] = (await rpc.until("serverRequest/resolved"))["params"][
            "requestId"
        ] == asked[name]
    # The first client answers late; the answer is ignored and the turn goes on.
    await first.send({"id": asked["first"], "result": {"decision": "decline"}})
    completed = {}
    for name, rpc in (("first", first), ("second", second), ("third", third)):
        done = (await rpc.until("turn/completed"))["params"]
        completed[name] = done["turn"]["status"]
    return {
        "approval_asked_of_all": sorted(asked),
        "resolved_to_all": resolved,
        "completed": completed,
        "command_ran_once": (home / "out.txt").read_text() == "hi\n",
        "model_requests": len(model.requests),
    }


def test_t6_three_clients_fan_out_and_the_first_approval_wins(claim, tmp_path, quiet, signed_in):  # noqa: F811
    codex = server_binary()
    direct, gated = _both_with_folder(claim, codex, tmp_path, three_clients)
    assert direct == gated, (direct, gated)
    assert direct["resolved_to_all"] == {"first": True, "second": True, "third": True}
    assert set(direct["completed"].values()) == {"completed"}
    assert direct["command_ran_once"] and direct["model_requests"] == 2


def _both_with_folder(claim, codex, tmp_path, scenario):
    """Runs `scenario` twice; the mock model's command names each run's own folder."""
    import remote_conform_runs as runs

    async def run(kind, name):
        items = [[command_call(tmp_path / name)]]
        return await kind(codex, tmp_path, scenario, items=items, approval="on-request")

    direct = functools.partial(runs.direct, claim)
    return asyncio.run(run(direct, "direct")), asyncio.run(run(runs.gated, "gated"))


async def reconnect(attach, home, model):
    """T7: the only client leaves with the approval pending; a new client resumes and answers it."""
    first = await attach()
    await first.initialize()
    thread = (await first.call("thread/start", {"cwd": str(home)}))["result"]["thread"]["id"]
    await first.call(
        "turn/start",
        {"threadId": thread, "input": [{"type": "text", "text": "go", "text_elements": []}]},
    )
    await first.until(APPROVAL)
    await first.close()
    await asyncio.sleep(1)
    second = await attach()
    await second.initialize()
    resumed = await second.call("thread/resume", {"threadId": thread})
    pending = await second.until(APPROVAL)
    await second.send({"id": pending["id"], "result": {"decision": "accept"}})
    done = (await second.until("turn/completed"))["params"]["turn"]["status"]
    return {
        "resume_ok": "error" not in resumed,
        "pending_approval_replayed": pending["params"]["itemId"] == "c1",
        "turn": done,
        "command_ran": (home / "out.txt").read_text() == "hi\n",
    }


def test_t7_a_new_client_resumes_and_gets_the_pending_approval(claim, tmp_path, quiet, signed_in):  # noqa: F811
    codex = server_binary()
    direct, gated = _both_with_folder(claim, codex, tmp_path, reconnect)
    assert direct == gated, (direct, gated)
    assert direct == {
        "resume_ok": True,
        "pending_approval_replayed": True,
        "turn": "completed",
        "command_ran": True,
    }
