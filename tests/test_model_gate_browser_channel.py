"""The browser reverse channel through the router (BROWSER_USE BR-4, REMOTE_SESSIONS RS-11, row BX5).

Stand-in nodes behind the real `Router`; the test plays the client's end and a node's end of
`ragon-rs/browser/src/reverse_wire.rs`. Without the change the router answers the client's frames
with "Invalid request" and drops the node's, so each test fails on the parent commit.
"""

import asyncio
import json
import re
from pathlib import Path

import pytest
from test_model_gate_router import Rig, SimNode, run, thread

from dreamference.vllm_server import model_gate_router as mgr

TAG = mgr.BROWSER_TAG
RUST = Path(__file__).resolve().parents[1] / "ragon-rs/browser/src"


class BrowserNode(SimNode):
    """A stand-in node that keeps the channel's frames apart from the JSON-RPC ones."""

    def __init__(self, name, threads=()):
        super().__init__(name, threads)
        self.frames: list[dict] = []

    async def answered(self, link, message):
        if TAG in message:
            self.frames.append(message)
        else:
            await super().answered(link, message)

    def take(self):
        frames, self.frames = self.frames, []
        return frames

    async def ask(self, call_id="c1", link=-1, **changed):
        """The node's end sends one call; `changed` overrides or (None) removes envelope members."""
        request = {
            "session_id": f"{self.name.lower()}1",
            "epoch": 1,
            "call_id": call_id,
            "tool": "browser_open",
            "arguments": {"url": "https://example.com"},
            **changed,
        }
        request = {name: value for name, value in request.items() if value is not None}
        await self.links[link].send({TAG: "call", "request": request})
        return request


def attach(session="a1", epoch=1, **extra):
    return {TAG: "attach", "session_id": session, "epoch": epoch, **extra}


def answer(call_id="c1", **changed):
    reply = {"call_id": call_id, "is_error": False, "text": "page", "untrusted": True, **changed}
    return {TAG: "reply", "reply": reply}


def refused(call_id, text=mgr.BROWSER_DETACHED):
    return answer(call_id, is_error=True, text=text)


async def settle():
    for _ in range(30):
        await asyncio.sleep(0)


def rig(**kw):
    nodes = {
        "A": BrowserNode("A", [thread("a1", 10), thread("a2", 30)]),
        "B": BrowserNode("B", [thread("b1", 20)]),
    }
    return nodes["A"], nodes["B"], Rig(nodes, **kw)


async def begin(live):
    """The handshake and one list, so the connection knows every thread."""
    await live.start()
    await live.driver.call("thread/list")
    await settle()
    live.driver.drain()
    live.driver.seen.clear()


def seen(live):
    live.driver.drain()
    messages, live.driver.seen = live.driver.seen, []
    return messages


def test_the_router_names_and_limits_are_those_of_the_two_rust_ends():
    wire, node, host = (
        (RUST / name).read_text() for name in ("reverse_wire.rs", "reverse_node.rs", "reverse.rs")
    )
    assert f'TAG: &str = "{TAG}"' in wire
    assert f'DETACHED_SENTENCE: &str = "{mgr.BROWSER_DETACHED}"' in host
    assert "MAX_CALL_FRAME: usize = MAX_ARGUMENT_BYTES + 1024" in wire
    assert "MAX_ARGUMENT_BYTES: usize = 64 * 1024" in host
    assert mgr.MAX_BROWSER_CALL == 65 * 1024
    assert "MAX_OUTPUT_BYTES: usize = 256 * 1024" in host
    assert mgr.MAX_BROWSER_TEXT == 256 * 1024
    assert f"MAX_RUNNING: usize = {mgr.MAX_BROWSER_CALLS}" in wire
    keys = re.search(r"REPLY_KEYS: \[&str; 5\] = \[(.*?)\]", node).group(1)
    assert set(re.findall(r'"(\w+)"', keys)) == mgr.BROWSER_REPLY_KEYS | {"image_png"}
    keys = re.search(r"ENVELOPE_KEYS: \[&str; 5\] = \[(.*?)\]", host, re.DOTALL).group(1)
    assert set(re.findall(r'"(\w+)"', keys)) == mgr.BROWSER_CALL_KEYS


def test_a_call_reaches_the_attached_client_and_its_answer_goes_back_once():
    async def body():
        _, node_b, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach("b1"))
            await settle()
            assert node_b.take() == [attach("b1")]
            request = await node_b.ask()
            await settle()
            assert seen(live) == [{TAG: "call", "request": request}]
            await live.driver.send(answer(image_png="AAAA"))
            await live.driver.send(answer(text="again"))
            await settle()
            assert node_b.take() == [answer(image_png="AAAA")]
            assert seen(live) == []  # nothing of the channel is answered as JSON-RPC

    run(body())


def test_a_call_before_the_attach_and_after_the_detach_gets_the_sentence_and_not_the_client():
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await node_a.ask("early")
            await settle()
            assert node_a.take() == [refused("early")]
            await live.driver.send(attach())
            await live.driver.send({TAG: "detach"})
            await settle()
            await node_a.ask("late")
            await settle()
            assert node_a.take() == [attach(), {TAG: "detach"}, refused("late")]
            assert seen(live) == []

    run(body())


def test_an_answer_that_comes_after_the_detach_is_dropped():
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await settle()
            await node_a.ask()
            await settle()
            await live.driver.send({TAG: "detach"})
            await live.driver.send(answer(text="private page"))
            await settle()
            assert node_a.take() == [attach(), {TAG: "detach"}]

    run(body())


def test_a_switch_to_a_thread_on_another_node_detaches_the_first_node_and_ends_its_calls():
    async def body():
        node_a, node_b, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach("a1", 1))
            await settle()
            await node_a.ask("old")
            await settle()
            await live.driver.send(attach("b1", 2))
            await settle()
            seen(live)
            await live.driver.send(answer("old"))
            await node_a.ask("more")
            request = await node_b.ask("new", epoch=2)
            await settle()
            assert node_a.take() == [attach("a1", 1), {TAG: "detach"}, refused("more")]
            assert node_b.take() == [attach("b1", 2)]
            assert seen(live) == [{TAG: "call", "request": request}]

    run(body())


def test_a_late_call_or_answer_of_the_older_attachment_leaves_the_newer_one_and_its_call_alone():
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach("a1", 1))
            await settle()
            await node_a.ask("one")
            await settle()
            await live.driver.send(attach("a2", 2))
            await settle()
            await node_a.ask("two", session_id="a2", epoch=2)
            await settle()
            node_a.take()
            await node_a.ask("stale")  # session a1, epoch 1
            await live.driver.send(answer("one"))
            await live.driver.send(answer("two"))
            await settle()
            assert node_a.take() == [refused("stale"), answer("two")]

    run(body())


@pytest.mark.parametrize(
    "bad",
    [
        attach(epoch=1),
        attach(epoch=0),
        attach(epoch=True),
        attach(epoch=2.0),
        attach(epoch=2**64),
        attach("nobody", 2),
        attach("", 2),
        attach("x" * 129, 2),
        attach(epoch=2, approvals="all"),
        {TAG: "attach", "epoch": 2},
        {TAG: "attach", "session_id": ["a1"], "epoch": 2},
    ],
)
def test_a_refused_attach_reaches_no_node_and_ends_the_attachment_before_it(bad):
    async def body():
        node_a, node_b, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await live.driver.send(bad)
            await settle()
            await node_a.ask()
            await settle()
            assert node_a.take() == [attach(), {TAG: "detach"}, refused("c1")]
            assert node_b.take() == []
            await live.driver.send(attach(epoch=3))
            await settle()
            assert node_a.take() == [attach(epoch=3)]

    run(body())


@pytest.mark.parametrize(
    ("changed", "text"),
    [
        ({"epoch": 2}, mgr.BROWSER_DETACHED),
        ({"epoch": True}, mgr.BROWSER_DETACHED),
        ({"session_id": "a2"}, mgr.BROWSER_DETACHED),
        ({"session_id": None}, mgr.BROWSER_DETACHED),
        ({"approved": True}, "malformed browser call"),
        ({"tool": None}, "malformed browser call"),
        ({"tool": "x" * 65}, "malformed browser call"),
        ({"arguments": "url"}, "malformed browser call"),
        ({"arguments": {"text": "x" * 66 * 1024}}, "malformed browser call"),
    ],
)
def test_a_forged_or_malformed_call_is_answered_to_the_node_and_never_reaches_the_client(
    changed, text
):
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await settle()
            node_a.take()
            await node_a.ask(**changed)
            await settle()
            assert node_a.take() == [refused("c1", text)]
            assert seen(live) == []

    run(body())


def test_another_node_cannot_use_the_attachment():
    async def body():
        node_a, node_b, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await settle()
            node_a.take()
            await node_b.ask(session_id="a1")
            await settle()
            assert node_b.take() == [refused("c1")]
            assert node_a.take() == []
            assert seen(live) == []

    run(body())


def test_each_end_can_send_only_its_own_kinds():
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await settle()
            node_a.take()
            call = {"session_id": "a1", "epoch": 1, "call_id": "x", "tool": "t", "arguments": {}}
            for frame in (
                {TAG: "call", "request": call},
                {TAG: "approve"},
                {TAG: ["attach"]},
                {TAG: "detach", "session_id": "a2"},
                {TAG: "reply", "reply": "c1"},
                {TAG: "reply", "reply": {"call_id": ["c1"]}},
                {**answer(), "id": 5},
                {TAG: "x", "id": 5, "method": "thread/read", "params": {"threadId": "a1"}},
            ):
                await live.driver.send(frame)
            for frame in (
                attach(),
                {TAG: "detach"},
                answer(),
                {TAG: "call", "request": call, "id": 1},
                {TAG: "call", "request": {**call, "call_id": 7}},
                {TAG: "x", "method": "turn/started", "params": {"threadId": "a1"}},
            ):
                await node_a.links[-1].send(frame)
            await settle()
            assert node_a.take() == []
            assert seen(live) == []
            await node_a.ask()  # the attachment is still the live one
            await settle()
            assert len(seen(live)) == 1

    run(body())


@pytest.mark.parametrize(
    "changed",
    [
        {"untrusted": False},
        {"is_error": 1},
        {"text": None},
        {"text": "x" * (256 * 1024 + 1)},
        {"image_png": 5},
        {"image_png": "A" * (1024 * 1024 + 1)},
        {"approved": True},
    ],
)
def test_an_answer_the_channel_does_not_name_becomes_an_error_at_once(changed):
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await settle()
            await node_a.ask()
            await settle()
            node_a.take()
            await live.driver.send(answer(**changed))
            await settle()
            assert node_a.take() == [refused("c1", "your own browser's answer was not usable")]

    run(body())


def test_open_calls_are_bounded_and_an_answer_makes_room():
    async def body():
        node_a, _, live = rig()
        async with live:
            await begin(live)
            await live.driver.send(attach())
            await settle()
            node_a.take()
            for number in range(mgr.MAX_BROWSER_CALLS + 1):
                await node_a.ask(f"c{number}")
            await settle()
            assert node_a.take() == [refused("c8", "too many browser calls at once")]
            assert len(seen(live)) == mgr.MAX_BROWSER_CALLS
            await live.driver.send(answer("c0"))
            await settle()
            await node_a.ask("c9")
            await settle()
            assert node_a.take() == [answer("c0")]
            assert len(seen(live)) == 1

    run(body())


def test_nothing_of_the_channel_passes_before_the_handshake():
    async def body():
        node_a, _, live = rig()
        async with live:
            await live.driver.send(attach())
            await node_a_opened(node_a)
            await node_a.ask()
            await settle()
            assert node_a.take() == [refused("c1")]
            assert seen(live) == []

    async def node_a_opened(node):
        while not node.links:
            await asyncio.sleep(0)

    run(body())


def test_a_lost_node_ends_the_attachment_and_an_attach_while_it_is_away_arrives_at_its_return():
    async def body():
        _, node_b, live = rig()
        live.router.settings.redial = (0.05,)
        live.router.settings.settle = 0.01
        async with live:
            await begin(live)
            await live.driver.send(attach("b1", 1))
            await settle()
            await node_b.ask("old")
            await settle()
            live.broken.add("B")
            await node_b.links[-1].close()
            await settle()
            node_b.take()
            seen(live)
            await live.driver.send(answer("old"))
            await live.driver.send(attach("b1", 2))
            await settle()
            assert node_b.take() == []
            live.broken.clear()
            while not node_b.frames:
                await asyncio.sleep(0.01)
            assert node_b.take() == [attach("b1", 2)]
            seen(live)
            request = await node_b.ask("new", epoch=2)
            await settle()
            assert {TAG: "call", "request": request} in seen(live)

    run(body())


def test_a_node_that_returns_does_not_get_the_old_attachment_back():
    async def body():
        _, node_b, live = rig()
        live.router.settings.redial = (0.01,)
        live.router.settings.settle = 0.01
        async with live:
            await begin(live)
            await live.driver.send(attach("b1", 1))
            await settle()
            node_b.take()
            await node_b.links[-1].close()
            while len(node_b.links) < 2 or live.router.paused:
                await asyncio.sleep(0.01)
            await node_b.ask()
            await settle()
            assert node_b.take() == [refused("c1")]

    run(body())


def test_a_browser_frame_keeps_its_size_on_the_wire_in_every_language():
    frame = answer(text="网页" * 1000)
    raw = mgr.wire_bytes(frame)
    assert len(raw) < 6200
    assert json.loads(raw) == frame
    lone = answer(text="\ud800")
    assert json.loads(mgr.wire_bytes(lone)) == lone
    assert mgr.wire_bytes({"method": "ü"}) == b'{"method":"\\u00fc"}'
