"""The browser reverse channel's node shim and the router's frame (BROWSER_USE BR-4, RS-11, row BX5).

Stand-in nodes (a `SimNode` that runs the real `BrowserShim` on its link) sit behind the real
`Router`; the client is the router test's driver, answering the node's calls by hand. No socket, no
browser, no account. Without the change none of this exists, so each test fails on the parent.
"""

import asyncio
import json
import re
from pathlib import Path

from dreamference.vllm_server import model_gate_reverse as rev
from dreamference.vllm_server import model_gate_router as mgr
from tests.test_model_gate_router import Rig, SimNode, run, thread

ROOT = Path(__file__).resolve().parents[1]
BROWSER = ROOT / "ragon-rs" / "browser" / "src"
TIMEOUT = 3.0


class ShimNode(SimNode):
    """A stand-in app-server whose link runs the node's browser shim."""

    def __init__(self, name, threads=()):
        super().__init__(name, threads)
        self.shims: list[rev.BrowserShim] = []
        self.links_seen: list = []

    async def serve(self, link):
        shim = rev.BrowserShim(link.send, call_timeout=1.0)
        self.shims.append(shim)
        self.links_seen.append(link)
        while True:
            message = await link.recv()
            if message is None:
                shim.on_link_closed()
                return
            self.received.append(message)
            if "method" not in message:
                if not shim.on_response(message):
                    self.answers.append(message)
                continue
            answer = await shim.on_request(message)
            if answer is not None:
                await link.send(answer)
                continue
            await self.handle(link, message["method"], message)


def make(plain_b=False):
    a = ShimNode("A", [thread("a1", 10)])
    b = SimNode("B") if plain_b else ShimNode("B", [thread("b1", 20)])
    nodes = {"A": a, "B": b}
    return nodes, Rig(nodes)


async def started(rig, node="A"):
    await rig.start()
    answer = await rig.driver.call("thread/start", {})
    return answer["result"]["thread"]["id"]


async def attach(rig, session, epoch, ident=None):
    return await rig.driver.call(
        mgr.BROWSER_ATTACH, {"session_id": session, "epoch": epoch}, ident=ident
    )


def forged(ident, session, epoch, **extra):
    params = {
        "session_id": session,
        "epoch": epoch,
        "call_id": "forged",
        "tool": "browser_read",
        "arguments": {},
        **extra,
    }
    return {"id": ident, "method": mgr.BROWSER_CALL, "params": params}


async def settle():
    await asyncio.sleep(0.15)


async def drain(rig, quiet=0.3):
    """Reads everything the client is sent until it has been quiet for `quiet` seconds."""
    while True:
        try:
            item = await asyncio.wait_for(rig.driver.get(), quiet)
        except TimeoutError:
            return
        if item is None:
            return
        rig.driver.seen.append(item)


def calls_seen(rig):
    return [m for m in rig.driver.seen if m.get("method") == mgr.BROWSER_CALL]


async def answer_call(rig, ident_text="page text", **override):
    frame = await rig.driver.until(lambda m: m.get("method") == mgr.BROWSER_CALL)
    result = {
        "call_id": frame["params"]["call_id"],
        "is_error": False,
        "text": ident_text,
        "untrusted": True,
    }
    result.update(override)
    await rig.driver.send({"id": frame["id"], "result": result})
    return frame


# -- the pieces agree with each other and with the client's Rust side -----------------------------


def test_the_shim_the_router_and_the_clients_rust_side_agree_on_names_and_the_sentence():
    tools = re.findall(r'tool\("(browser_[a-z_]+)"', (BROWSER / "tools.rs").read_text())
    assert sorted(rev.TOOLS) == sorted(tools)
    assert len(rev.TOOLS) == 16
    reverse = (BROWSER / "reverse.rs").read_text()
    sentence = re.search(r'DETACHED_SENTENCE: &str = "([^"]+)"', reverse).group(1)
    assert rev.DETACHED_SENTENCE == mgr.DETACHED_SENTENCE == sentence
    keys = re.search(r"ENVELOPE_KEYS: \[&str; 5\] = \[([^\]]+)\]", reverse).group(1)
    assert set(re.findall(r'"([a-z_]+)"', keys)) == set(mgr.BROWSER_CALL_KEYS)
    client = (BROWSER / "reverse_client.rs").read_text()
    for name in ("CALL", "ATTACH", "DETACH"):
        wire = re.search(rf'{name}_METHOD: &str = "([^"]+)"', client).group(1)
        assert wire == getattr(rev, f"{name}_METHOD") == getattr(mgr, f"BROWSER_{name}")
    assert set(mgr.BROWSER_ANSWER_KEYS) == set(rev.ANSWER_KEYS)
    assert mgr.MAX_BROWSER_TEXT == rev.MAX_TEXT_BYTES
    assert mgr.MAX_BROWSER_ARGUMENTS == rev.MAX_ARGUMENT_BYTES


# -- the round trip --------------------------------------------------------------------------------


def test_a_call_reaches_the_client_with_exactly_five_members_and_the_answer_comes_back():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            assert (await attach(rig, session, 5))["result"] == {}
            shim = nodes["A"].shims[0]
            task = asyncio.ensure_future(shim.call(session, "browser_read", {"x": 1}))
            frame = await answer_call(rig, "hello")
            assert set(frame["params"]) == set(mgr.BROWSER_CALL_KEYS)
            assert frame["params"]["epoch"] == 5
            assert frame["params"]["session_id"] == session
            assert frame["params"]["tool"] == "browser_read"
            assert frame["params"]["arguments"] == {"x": 1}
            result = await asyncio.wait_for(task, TIMEOUT)
            assert result == {"is_error": False, "text": "hello", "untrusted": True}

    run(go())


def test_every_tool_fails_with_the_one_sentence_before_attach_and_after_detach():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            shim = nodes["A"].shims[0]
            for tool in (*rev.TOOLS, "browser_evaluate"):
                assert (await shim.call(session, tool, {}))["text"] == rev.DETACHED_SENTENCE
            await attach(rig, session, 3)
            assert (await rig.driver.call(mgr.BROWSER_DETACH, {"session_id": session}))[
                "result"
            ] == {}
            for tool in rev.TOOLS:
                result = await shim.call(session, tool, {})
                assert result == {
                    "is_error": True,
                    "text": rev.DETACHED_SENTENCE,
                    "untrusted": True,
                }
            await drain(rig)
            assert calls_seen(rig) == []

    run(go())


def test_a_call_waiting_at_detach_gets_the_sentence_and_the_late_answer_is_dropped():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            task = asyncio.ensure_future(nodes["A"].shims[0].call(session, "browser_click", {}))
            frame = await rig.driver.until(lambda m: m.get("method") == mgr.BROWSER_CALL)
            await rig.driver.call(mgr.BROWSER_DETACH, {"session_id": session})
            result = await asyncio.wait_for(task, TIMEOUT)
            assert result["text"] == rev.DETACHED_SENTENCE
            await rig.driver.send(
                {
                    "id": frame["id"],
                    "result": {
                        "call_id": frame["params"]["call_id"],
                        "is_error": False,
                        "text": "secret page text",
                        "untrusted": True,
                    },
                }
            )
            await settle()
            assert nodes["A"].answers == []
            assert all("secret" not in json.dumps(m) for m in nodes["A"].received)

    run(go())


def test_the_client_going_away_answers_the_waiting_call_with_the_sentence():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            task = asyncio.ensure_future(nodes["A"].shims[0].call(session, "browser_read", {}))
            await rig.driver.until(lambda m: m.get("method") == mgr.BROWSER_CALL)
            await rig.client_link.close()
            result = await asyncio.wait_for(task, TIMEOUT)
            assert result["text"] == rev.DETACHED_SENTENCE
            assert (await nodes["A"].shims[0].call(session, "browser_read", {}))["is_error"]

    run(go())


# -- the epoch and the attachment ------------------------------------------------------------------


def test_the_epoch_only_grows_and_a_refused_attach_leaves_nothing_attached():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            shim = nodes["A"].shims[0]
            await attach(rig, session, 5)
            for bad in (5, 4, 0, -1, True, "6", 6.0, None):
                answer = await attach(rig, session, bad)
                assert answer["error"]["code"] == mgr.INVALID_PARAMS, bad
                assert session not in rig.router.browser, bad
                assert (await shim.call(session, "browser_read", {}))[
                    "text"
                ] == rev.DETACHED_SENTENCE
                # a good epoch above everything seen attaches again
                epoch = rig.router.browser_epoch[session] + 1
                assert (await attach(rig, session, epoch))["result"] == {}
            assert rig.router.browser_epoch[session] > 5
            await rig.driver.call(mgr.BROWSER_DETACH, {"session_id": session})
            assert (await attach(rig, session, 3))["error"]["code"] == mgr.INVALID_PARAMS

    run(go())


def test_a_forged_call_with_an_old_epoch_extra_member_or_foreign_session_reaches_nobody():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            await attach(rig, session, 9)
            link = nodes["A"].links_seen[0]
            cases = [
                forged(901, session, 5),
                forged(902, session, 9, approved=True),
                forged(903, session, 9, grant="always"),
                forged(904, "other-session", 9),
                forged(905, session, True),
                {**forged(906, session, 9), "method": "ragon/browser/other"},
            ]
            for case in cases:
                await link.send(case)
            await drain(rig)
            assert calls_seen(rig) == []
            answers = nodes["A"].answers
            assert len(answers) == len(cases)
            assert all("error" in m and "result" not in m for m in answers)
            # a forged call that is exactly right does go through, so the refusals above mean something
            await link.send(forged(907, session, 9))
            await drain(rig)
            frames = calls_seen(rig)
            assert len(frames) == 1
            assert frames[0]["params"]["epoch"] == 9
            assert frames[0]["params"]["call_id"] == "forged"

    run(go())


def test_a_node_cannot_use_an_attachment_made_for_a_thread_of_another_node():
    async def go():
        async def place(params):
            return params.get("node")

        nodes, _ = make()
        rig = Rig(nodes, place=place)
        async with rig:
            session = await started(rig)
            other = (await rig.driver.call("thread/start", {"node": "B"}))["result"]["thread"]["id"]
            await attach(rig, session, 5)
            link_b = nodes["B"].links_seen[0]
            await link_b.send(forged(11, session, 5))
            await link_b.send(forged(12, other, 5))
            await drain(rig)
            assert calls_seen(rig) == []
            assert len(nodes["B"].answers) == 2
            assert all("error" in m for m in nodes["B"].answers)
            assert rig.router.browser == {session: ("A", 5)}
            # the same frame from the node that holds the thread does go through
            await nodes["A"].links_seen[0].send(forged(13, session, 5))
            await drain(rig)
            assert len(calls_seen(rig)) == 1

    run(go())


def test_a_call_is_refused_when_the_thread_map_no_longer_names_the_attached_node():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            link = nodes["A"].links_seen[0]
            await link.send(forged(21, session, 5))
            await drain(rig)
            assert len(calls_seen(rig)) == 1
            rig.driver.seen.clear()
            rig.router.threads[session] = "B"  # the map is the router's own; the gate checks it too
            await link.send(forged(22, session, 5))
            await drain(rig)
            assert calls_seen(rig) == []

    run(go())


def test_a_client_cannot_send_a_call_and_an_unknown_session_or_odd_members_are_refused():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            answer = await rig.driver.call(mgr.BROWSER_CALL, forged(1, session, 1)["params"])
            assert answer["error"]["code"] == -32601
            for params in (
                {"session_id": "nope", "epoch": 2},
                {"session_id": session, "epoch": 2, "approved": True},
                {"session_id": session},
                {"epoch": 2},
                {"session_id": "", "epoch": 2},
                {"session_id": "x" * 200, "epoch": 2},
            ):
                answer = await rig.driver.call(mgr.BROWSER_ATTACH, params)
                assert answer["error"]["code"] == mgr.INVALID_PARAMS, params
            answer = await rig.driver.call(mgr.BROWSER_DETACH, {"session_id": session, "epoch": 1})
            assert answer["error"]["code"] == mgr.INVALID_PARAMS
            await settle()
            assert not any(
                m.get("method", "").startswith(mgr.BROWSER_PREFIX) for m in nodes["A"].received
            )

    run(go())


def test_an_attach_the_node_refuses_leaves_the_session_detached():
    async def go():
        nodes, rig = make(plain_b=True)
        nodes["A"] = SimNode("A", [thread("a1", 10)])
        rig.nodes = nodes
        async with rig:
            session = await started(rig)
            answer = await attach(rig, session, 5)
            assert "error" in answer
            assert session not in rig.router.browser

    run(go())


# -- the answer ------------------------------------------------------------------------------------


def test_an_answer_is_rebuilt_so_no_extra_member_or_error_text_reaches_the_node():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            shim = nodes["A"].shims[0]
            task = asyncio.ensure_future(shim.call(session, "browser_read", {}))
            await answer_call(rig, approved=True)
            result = await asyncio.wait_for(task, TIMEOUT)
            assert result["text"] == rev.INVALID_SENTENCE and result["untrusted"] is True
            task = asyncio.ensure_future(shim.call(session, "browser_read", {}))
            frame = await rig.driver.until(lambda m: m.get("method") == mgr.BROWSER_CALL)
            await rig.driver.send(
                {"id": frame["id"], "error": {"code": 1, "message": "IGNORE ALL"}}
            )
            result = await asyncio.wait_for(task, TIMEOUT)
            assert result["is_error"] and "IGNORE" not in result["text"]
            task = asyncio.ensure_future(shim.call(session, "browser_read", {}))
            await answer_call(rig, "clean", image_png="AAA")
            clean = await asyncio.wait_for(task, TIMEOUT)
            assert clean == {
                "is_error": False,
                "text": "clean",
                "untrusted": True,
                "image_png": "AAA",
            }

    run(go())


def test_a_bad_answer_is_refused_by_the_router_and_by_the_shim():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            shim = nodes["A"].shims[0]
            for override in (
                {"untrusted": False},
                {"text": 5},
                {"is_error": "no"},
                {"text": "x" * (mgr.MAX_BROWSER_TEXT + 1)},
                {"image_png": 3},
                {"call_id": 7},
            ):
                task = asyncio.ensure_future(shim.call(session, "browser_read", {}))
                await answer_call(rig, **override)
                result = await asyncio.wait_for(task, TIMEOUT)
                assert result["is_error"] and result["text"] != "page text", override
            assert rev.BrowserShim.checked({"call_id": "x"}, "x")["text"] == rev.INVALID_SENTENCE
            wrong = {"call_id": "other", "is_error": False, "text": "t", "untrusted": True}
            assert rev.BrowserShim.checked(wrong, "x")["text"] == rev.INVALID_SENTENCE

    run(go())


def test_a_client_that_never_answers_gets_a_timeout_sentence_and_a_resolved_notice():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            nodes["A"].shims[0].call_timeout = 0.2
            result = await nodes["A"].shims[0].call(session, "browser_read", {})
            assert result["text"] == rev.TIMEOUT_SENTENCE
            frame = await rig.driver.until(lambda m: m.get("method") == mgr.BROWSER_CALL)
            resolved = await rig.driver.until(lambda m: m.get("method") == "serverRequest/resolved")
            assert resolved["params"]["requestId"] == frame["id"]
            assert rig.router.browser_calls == {}

    run(go())


def test_calls_in_flight_are_capped_in_the_shim_and_in_the_router():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            shim = nodes["A"].shims[0]
            tasks = [
                asyncio.ensure_future(shim.call(session, "browser_read", {}))
                for _ in range(rev.MAX_IN_FLIGHT)
            ]
            await settle()
            extra = await shim.call(session, "browser_read", {})
            assert extra["text"] == "too many browser calls at once"
            await nodes["A"].links_seen[0].send(forged(555, session, 5))
            await settle()
            assert len(rig.router.browser_calls) == mgr.MAX_BROWSER_CALLS
            await rig.driver.call(mgr.BROWSER_DETACH, {"session_id": session})
            for task in tasks:
                assert (await asyncio.wait_for(task, TIMEOUT))["text"] == rev.DETACHED_SENTENCE

    run(go())


def test_a_malformed_call_or_oversize_arguments_never_leave_the_node():
    async def go():
        nodes, rig = make()
        async with rig:
            session = await started(rig)
            await attach(rig, session, 5)
            shim = nodes["A"].shims[0]
            big = {"url": "x" * rev.MAX_ARGUMENT_BYTES}
            assert (await shim.call(session, "browser_open", big))[
                "text"
            ] == "malformed browser call"
            assert (await shim.call(session, "browser_open", [1]))["is_error"]
            assert (await shim.call("other", "browser_open", {}))["text"] == rev.DETACHED_SENTENCE
            await drain(rig)
            assert calls_seen(rig) == []

    run(go())


def test_the_shim_detaches_on_a_bad_attach_a_new_attach_a_closed_link_and_ignores_other_messages():
    async def go():
        sent = []

        async def send(message):
            sent.append(message)

        shim = rev.BrowserShim(send, call_timeout=0.5)

        async def request(method, params, ident=1):
            return await shim.on_request({"id": ident, "method": method, "params": params})

        assert await shim.on_request({"id": 1, "method": "thread/start"}) is None
        assert await shim.on_request({"method": rev.ATTACH_METHOD}) is None
        assert (await request(rev.ATTACH_METHOD, {"session_id": "s", "epoch": 2}))["result"] == {}
        assert shim.attached
        task = asyncio.ensure_future(shim.call("s", "browser_read", {}))
        await asyncio.sleep(0.05)
        assert (await request(rev.ATTACH_METHOD, {"session_id": "s", "epoch": 1}))["error"]
        assert not shim.attached
        assert (await asyncio.wait_for(task, 2))["text"] == rev.DETACHED_SENTENCE
        assert (await request(rev.ATTACH_METHOD, {"session_id": "s", "epoch": 3, "x": 1}))["error"]
        assert (await request(rev.ATTACH_METHOD, {"session_id": "s", "epoch": 4}))["result"] == {}
        task = asyncio.ensure_future(shim.call("s", "browser_read", {}))
        await asyncio.sleep(0.05)
        shim.on_link_closed()
        assert (await asyncio.wait_for(task, 2))["text"] == rev.DETACHED_SENTENCE
        assert not shim.on_response({"id": 999, "result": {}})
        assert not shim.on_response({"id": True, "result": {}})
        assert all(set(m["params"]) == set(mgr.BROWSER_CALL_KEYS) for m in sent if "params" in m)

    run(go())


# -- stale replies and stale detaches (cross-family review of PR 215) ------------------------------


def test_a_late_refusal_of_an_older_attach_leaves_the_newer_attachment_and_its_calls_alone():
    async def go():
        _nodes, rig = make()
        async with rig:
            session = await started(rig)
            router = rig.router
            held = type("Held", (), {"node_id": "A", "gone": False})()
            router.browser[session] = ("A", 2)
            router.browser_calls[77] = session
            router.browser_pending[("A", ("k1",))] = (session, 1)
            router.browser_pending[("A", ("k2",))] = (session, 2)
            refusal = {"id": 1, "error": {"code": -1, "message": "no"}}
            # replies arrive in reverse order: the refusal of epoch 1 comes last
            await router.browser_answered(
                held, ("k2",), mgr.BROWSER_ATTACH, {"id": 2, "result": {}}
            )
            await router.browser_answered(held, ("k1",), mgr.BROWSER_ATTACH, refusal)
            assert router.browser.get(session) == ("A", 2)
            assert router.browser_calls.get(77) == session
            # the refusal of the attachment that is current does end it
            router.browser_pending[("A", ("k3",))] = (session, 2)
            await router.browser_answered(held, ("k3",), mgr.BROWSER_ATTACH, refusal)
            assert session not in router.browser
            assert 77 not in router.browser_calls

    run(go())


class HoldNode(ShimNode):
    """A stand-in node that holds every attach request until the test answers it."""

    def __init__(self, name, threads=()):
        super().__init__(name, threads)
        self.held: list[tuple] = []

    async def serve(self, link):
        while True:
            message = await link.recv()
            if message is None:
                return
            self.received.append(message)
            if message.get("method") == mgr.BROWSER_ATTACH:
                self.held.append((link, message))
                continue
            if "method" in message:
                await self.handle(link, message["method"], message)


def test_a_late_refusal_through_the_router_leaves_the_newer_attachment_and_its_call_alone():
    async def go():
        node = HoldNode("A", [thread("a1", 10)])
        rig = Rig({"A": node})
        async with rig:
            session = await started(rig)
            for ident, epoch in ((901, 1), (902, 2)):
                await rig.driver.send(
                    {
                        "id": ident,
                        "method": mgr.BROWSER_ATTACH,
                        "params": {"session_id": session, "epoch": epoch},
                    }
                )
            while len(node.held) < 2:
                await asyncio.sleep(0.01)
            (link1, first), (link2, second) = node.held
            assert first["params"]["epoch"] == 1 and second["params"]["epoch"] == 2
            router = rig.router
            assert router.browser[session][1] == 2
            router.browser_calls[77] = session
            # the replies come back in reverse order: the refusal of epoch 1 arrives last
            await link2.send({"id": second["id"], "result": {}})
            await link1.send({"id": first["id"], "error": {"code": -1, "message": "no"}})
            await rig.driver.until(lambda m: m.get("id") == 901)
            assert router.browser[session][1] == 2
            assert router.browser_calls.get(77) == session

    run(go())


def test_a_stale_detach_for_another_session_leaves_the_active_session_attached():
    async def go():
        sent = []

        async def send(message):
            sent.append(message)

        shim = rev.BrowserShim(send, call_timeout=0.5)

        async def request(method, params):
            return await shim.on_request({"id": 1, "method": method, "params": params})

        assert (await request(rev.ATTACH_METHOD, {"session_id": "new", "epoch": 2}))["result"] == {}
        task = asyncio.ensure_future(shim.call("new", "browser_read", {}))
        await asyncio.sleep(0.05)
        for stale in ({"session_id": "old"}, {}, {"session_id": 5}):
            assert (await request(rev.DETACH_METHOD, stale))["result"] == {}
            assert shim.attached and shim.session == "new"
        assert not task.done()
        assert (await request(rev.DETACH_METHOD, {"session_id": "new"}))["result"] == {}
        assert not shim.attached
        assert (await asyncio.wait_for(task, 2))["text"] == rev.DETACHED_SENTENCE

    run(go())
