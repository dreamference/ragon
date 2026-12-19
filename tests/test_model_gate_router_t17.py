"""T17 proof pass: router cases of T4-T9 that the main router tests do not state one by one.

Same in-process stand-in nodes as test_model_gate_router.py: archive and unarchive follow the thread
(T4), process and command requests stay on the home node whatever thread they name (T9), and a
client that cannot take a message is closed instead of stalling the others (T8).
"""

import asyncio

from test_model_gate_router import Rig, SimNode, run, thread

from dreamference.vllm_server import model_gate_router as mgr


class ArchiveNode(SimNode):
    """A node that also answers the archive family and process requests with its own name."""

    async def handle(self, link, method, message):
        if method in (
            "thread/archive",
            "thread/unarchive",
            "process/spawn",
            "command/exec",
            "command/exec/write",
        ):
            await link.send(self.reply(message, {"node": self.name, "method": method}))
        else:
            await super().handle(link, method, message)


def two_nodes():
    nodes = {
        "A": ArchiveNode("A", [thread("a1", 10)]),
        "B": ArchiveNode("B", [thread("b1", 20)]),
    }
    return nodes, Rig(nodes)


def test_archive_and_unarchive_go_to_the_node_that_holds_the_thread():
    async def go():
        nodes, rig = two_nodes()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            for method in ("thread/archive", "thread/unarchive"):
                got_b = await rig.driver.call(method, {"threadId": "b1"})
                got_a = await rig.driver.call(method, {"threadId": "a1"})
                assert got_b["result"]["node"] == "B"
                assert got_a["result"]["node"] == "A"
            assert not [m for m in nodes["A"].received if "b1" in str(m.get("params"))]

    run(go())


def test_process_and_command_requests_stay_on_the_home_node_whatever_thread_they_name():
    async def go():
        nodes, rig = two_nodes()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            for method in ("process/spawn", "command/exec", "command/exec/write"):
                answer = await rig.driver.call(method, {"threadId": "b1", "command": ["ls"]})
                assert answer["result"] == {"node": "A", "method": method}
            assert not [
                m
                for m in nodes["B"].received
                if str(m.get("method", "")).startswith(("process/", "command/"))
            ]

    run(go())


def test_a_client_that_cannot_take_a_message_is_closed_and_the_router_ends(monkeypatch):
    async def go():
        monkeypatch.setattr(mgr, "SEND_TIMEOUT_S", 0.2)
        _nodes, rig = two_nodes()
        async with rig:
            await rig.start()
            blocked = asyncio.Event()

            async def stuck(_message):
                await blocked.wait()

            rig.router.client.send = stuck
            closed = []

            async def close():
                closed.append(True)

            rig.router.client.close = close
            await rig.router.to_client({"method": "turn/started", "params": {}})
            assert closed
            assert rig.router.closing.is_set()

    run(go())
