"""The router (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, row RS2, T17).

In-process stand-in nodes (a small app-server each, on an in-memory link) sit behind the real
`Router`; the client is a test driver on the other end. No socket beyond the WebSocket codec's own
loopback test, no account, no model. Without the change none of this exists, so each test fails on
the parent commit.
"""

import asyncio
import contextlib
import json
import struct

import pytest

from dreamference.vllm_server import model_gate_router as mgr

TIMEOUT = 3.0


def run(coroutine):
    return asyncio.run(asyncio.wait_for(coroutine, 30))


class QueueLink:
    """One end of an in-memory link; `pair()` gives both ends."""

    def __init__(self):
        self.inbox: asyncio.Queue = asyncio.Queue()
        self.peer: QueueLink | None = None
        self.closed = False

    @classmethod
    def pair(cls):
        one, two = cls(), cls()
        one.peer, two.peer = two, one
        return one, two

    async def send(self, message):
        if self.closed or self.peer.closed:
            raise ConnectionError("closed")
        await self.peer.inbox.put(json.loads(json.dumps(message)))

    async def recv(self):
        item = await self.inbox.get()
        if isinstance(item, Exception):
            raise item
        return item

    async def close(self):
        if not self.closed:
            self.closed = True
            await self.inbox.put(None)
            if self.peer is not None:
                await self.peer.inbox.put(None)


class SimNode:
    """A stand-in app-server: threads, lists, one approval per turn, a few host-level calls."""

    def __init__(self, name, threads=()):
        self.name = name
        self.threads = [dict(item) for item in threads]
        self.received: list[dict] = []
        self.links: list[QueueLink] = []
        self.waiting: dict = {}
        self.answers: list[dict] = []
        self.count = 0
        self.tasks: list[asyncio.Task] = []

    async def open(self):
        mine, theirs = QueueLink.pair()
        self.links.append(theirs)
        self.tasks.append(asyncio.ensure_future(self.serve(theirs)))
        return mine

    def reply(self, message, result):
        return {"id": message["id"], "result": result}

    async def serve(self, link):
        while True:
            message = await link.recv()
            if message is None:
                return
            self.received.append(message)
            method = message.get("method")
            try:
                if method is None:
                    self.answers.append(message)
                    await self.answered(link, message)
                else:
                    await self.handle(link, method, message)
            except ConnectionError:
                return

    async def answered(self, link, message):
        await link.send(
            {
                "method": "serverRequest/resolved",
                "params": {"threadId": "x", "requestId": message["id"]},
            }
        )

    async def handle(self, link, method, message):  # noqa: C901, PLR0912
        params = message.get("params") or {}
        if method == "initialize":
            await link.send(
                self.reply(
                    message, {"userAgent": f"sim-{self.name}", "codexHome": f"/home/u/.{self.name}"}
                )
            )
        elif method == "initialized":
            await link.send({"method": "configWarning", "params": {"from": self.name}})
            await link.send({"method": "account/updated", "params": {"from": self.name}})
        elif method == "thread/start":
            self.count += 1
            ident = f"{self.name}-new{self.count}"
            self.threads.append(
                {"id": ident, "createdAt": 1000 + self.count, "updatedAt": 1000 + self.count}
            )
            await link.send(self.reply(message, {"thread": {"id": ident}}))
            await link.send({"method": "thread/started", "params": {"thread": {"id": ident}}})
        elif method in ("thread/resume", "thread/fork"):
            ident = params["threadId"] if method == "thread/resume" else f"{self.name}-fork"
            await link.send(self.reply(message, {"thread": {"id": ident}}))
        elif method == "thread/list":
            await link.send(self.reply(message, self.page(params, thread=True)))
        elif method == "thread/loaded/list":
            await link.send(self.reply(message, self.page(params, thread=False)))
        elif method == "turn/start":
            await link.send(self.reply(message, {"turn": {"id": "t1"}}))
            await link.send(
                {
                    "id": 1,
                    "method": "item/commandExecution/requestApproval",
                    "params": {"threadId": params["threadId"], "command": "ls"},
                }
            )
        elif method == "test/resolve":
            await link.send(
                {"method": "serverRequest/resolved", "params": {"threadId": "x", "requestId": 1}}
            )
            await link.send(self.reply(message, {}))
        elif method == "test/notify":
            await link.send({"method": "turn/started", "params": {"threadId": params["threadId"]}})
            await link.send(self.reply(message, {}))
        elif method == "test/badlist":
            await link.send(self.reply(message, {"data": "nope"}))
        elif method == "thread/read":
            known = any(item["id"] == params["threadId"] for item in self.threads)
            if known:
                await link.send(
                    self.reply(message, {"thread": {"id": params["threadId"], "node": self.name}})
                )
            else:
                await link.send(
                    {"id": message["id"], "error": {"code": -32600, "message": "thread not found"}}
                )
        elif method == "thread/search":
            found = self.page(params, thread=True)
            found["data"] = [
                {"thread": item, "snippet": "..." + item["id"]} for item in found["data"]
            ]
            await link.send(self.reply(message, getattr(self, "search_override", None) or found))
        elif method == "fs/readFile":
            await link.send(self.reply(message, {"node": self.name}))
        elif method == "test/silence":
            return
        else:
            await link.send({"id": message["id"], "error": {"code": -32601, "message": "unknown"}})

    def page(self, params, thread):
        limit = params.get("limit", 25)
        offset = int(params.get("cursor") or 0)
        if thread:
            key = "updatedAt" if params.get("sortKey") == "updated_at" else "createdAt"
            reverse = params.get("sortDirection", "desc") != "asc"
            ordered = sorted(
                self.threads, key=lambda item: (item[key], item["id"]), reverse=reverse
            )
        else:
            ordered = sorted(item["id"] for item in self.threads)
        chunk = ordered[offset : offset + limit]
        following = str(offset + limit) if offset + limit < len(ordered) else None
        result = {"data": chunk, "nextCursor": following}
        if thread:
            # Codex's reverse cursor includes the first row of the page as an anchor.
            result["backwardsCursor"] = str(len(ordered) - offset - 1) if chunk else None
        return result


def thread(ident, created):
    return {"id": ident, "createdAt": created, "updatedAt": created}


class Driver:
    """The client end: sends messages, reads answers, keeps everything else it saw."""

    def __init__(self, link):
        self.link = link
        self.seen: list[dict] = []
        self.next_id = 100

    async def send(self, message):
        await self.link.send(message)

    async def get(self):
        return await asyncio.wait_for(self.link.recv(), TIMEOUT)

    def drain(self):
        """Moves what already arrived into `seen`."""
        while not self.link.inbox.empty():
            self.seen.append(self.link.inbox.get_nowait())

    async def reply(self):
        while True:
            item = await self.get()
            if item is None or "method" not in item:
                return item
            self.seen.append(item)

    async def call(self, method, params=None, ident=None):
        ident = ident if ident is not None else self.next_id
        self.next_id += 1
        message = {"id": ident, "method": method}
        if params is not None:
            message["params"] = params
        await self.send(message)
        return await self.answer(ident)

    async def answer(self, ident):
        while True:
            item = await self.get()
            if item is None:
                raise ConnectionError("closed")
            if "method" not in item and item.get("id") == ident:
                return item
            self.seen.append(item)

    async def until(self, predicate):
        for item in self.seen:
            if predicate(item):
                self.seen.remove(item)
                return item
        while True:
            item = await self.get()
            if predicate(item):
                return item
            self.seen.append(item)


class Rig:
    """A router with stand-in nodes; `home` is where the connection was placed."""

    def __init__(self, nodes, home="A", place=None, locate=None, broken=()):
        self.nodes = nodes
        self.broken = set(broken)
        self.opened: list[str] = []
        client_side, router_side = QueueLink.pair()
        self.client_link = client_side

        async def opener(name):
            self.opened.append(name)
            if name in self.broken:
                raise ConnectionError("down")
            return await self.nodes[name].open()

        settings = mgr.Settings(
            home, frozenset(nodes), opener, locate=locate, place=place, node_timeout=1.0
        )
        self.router = mgr.Router(router_side, settings)
        self.driver = Driver(client_side)
        self.task = None

    async def __aenter__(self):
        self.task = asyncio.ensure_future(self.router.run())
        return self

    async def __aexit__(self, *exc):
        await self.client_link.close()
        with contextlib.suppress(Exception):
            await asyncio.wait_for(self.task, 5)

    async def start(self, **info):
        answer = await self.driver.call(
            "initialize", {"clientInfo": {"name": "t", "version": "1"}, **info}, ident=1
        )
        await self.driver.send({"method": "initialized"})
        return answer


def make(nodes=None, **kw):
    nodes = nodes or {
        "A": SimNode("A", [thread("a1", 10), thread("a2", 30), thread("a3", 50)]),
        "B": SimNode("B", [thread("b1", 20), thread("b2", 40), thread("b3", 60)]),
    }
    return nodes, Rig(nodes, **kw)


def ids(answer):
    return [item["id"] for item in answer["result"]["data"]]


# -- initialize ---------------------------------------------------------------------------------


def test_the_client_gets_the_home_answer_with_a_fixed_codex_home_and_its_own_id():
    async def go():
        _nodes, rig = make()
        async with rig:
            answer = await rig.start()
            assert answer["id"] == 1
            assert answer["result"]["codexHome"] == mgr.FIXED_CODEX_HOME
            assert answer["result"]["userAgent"] == "sim-A"
            assert "/home/u" not in json.dumps(answer)

    run(go())


def test_initialize_and_initialized_are_replayed_to_a_node_opened_later():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start(capabilities={"experimentalApi": True})
            await rig.driver.call("thread/list", {"limit": 5})
            sent = [m for m in nodes["B"].received if m.get("method") == "initialize"]
            assert len(sent) == 1
            assert sent[0]["params"]["clientInfo"] == {"name": "t", "version": "1"}
            assert sent[0]["params"]["capabilities"] == {"experimentalApi": True}
            assert str(sent[0]["id"]).startswith(mgr.INTERNAL_PREFIX)
            await asyncio.sleep(0.05)
            assert [m.get("method") for m in nodes["B"].received][:2] == [
                "initialize",
                "initialized",
            ]

    run(go())


def test_nothing_is_served_before_initialize_and_a_second_initialize_is_refused():
    async def go():
        nodes, rig = make()
        async with rig:
            early = await rig.driver.call("fs/readFile", {}, ident=5)
            assert early["error"]["code"] == mgr.INVALID_REQUEST
            assert not [m for m in nodes["A"].received if m.get("method") == "fs/readFile"]
            await rig.start()
            again = await rig.driver.call("initialize", {}, ident=6)
            assert again["error"] == {"code": mgr.INVALID_REQUEST, "message": "Already initialized"}

    run(go())


def test_a_refused_initialize_leaves_the_connection_uninitialized():
    async def go():
        nodes, rig = make()
        async with rig:
            nodes["A"].threads = []

            async def refuse(link, method, message):
                if "id" not in message:
                    return
                await link.send({"id": message["id"], "error": {"code": -32000, "message": "no"}})

            nodes["A"].handle = refuse
            answer = await rig.driver.call("initialize", {}, ident=1)
            assert answer["error"]["code"] == -32000
            later = await rig.driver.call("fs/readFile", {}, ident=2)
            assert later["error"]["message"] == "Not initialized"

    run(go())


# -- threads ------------------------------------------------------------------------------------


def test_requests_with_a_thread_id_go_to_the_node_that_holds_the_thread():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            listing = await rig.driver.call("thread/list", {"limit": 10})
            assert ids(listing) == ["b3", "a3", "b2", "a2", "b1", "a1"]
            assert (await rig.driver.call("thread/read", {"threadId": "b2"}))["result"]["thread"][
                "node"
            ] == "B"
            assert (await rig.driver.call("thread/read", {"threadId": "a2"}))["result"]["thread"][
                "node"
            ] == "A"

    run(go())


def test_thread_start_is_placed_per_thread_and_the_follow_ups_follow_it_but_a_fork_is_refused():
    async def go():
        async def place(params):
            return "B"

        nodes, rig = make(place=place)
        async with rig:
            await rig.start()
            started = await rig.driver.call("thread/start", {"cwd": "/x"})
            ident = started["result"]["thread"]["id"]
            assert ident.startswith("B-")
            assert not [m for m in nodes["A"].received if m.get("method") == "thread/start"]
            fork = await rig.driver.call("thread/fork", {"threadId": ident})
            assert fork["error"]["message"] == mgr.FORK_REFUSED
            assert not [m for m in nodes["B"].received if m.get("method") == "thread/fork"]
            await rig.driver.call("turn/start", {"threadId": ident})
            assert [m["method"] for m in nodes["B"].received if m.get("method") == "turn/start"]
            assert not [m for m in nodes["A"].received if m.get("method") == "turn/start"]

    run(go())


@pytest.mark.parametrize("chosen", ["Z", None, "boom"])
def test_a_placement_that_fails_or_names_a_stranger_means_the_home_node(chosen):
    async def go():
        async def place(params):
            if chosen == "boom":
                raise ConnectionError("down")
            return chosen

        _nodes, rig = make(place=place)
        async with rig:
            await rig.start()
            started = await rig.driver.call("thread/start", {})
            assert started["result"]["thread"]["id"].startswith("A-")
            assert "Z" not in rig.opened

    run(go())


def test_a_request_with_empty_params_reaches_the_node_with_its_params_field():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            started = await rig.driver.call("thread/start", {})
            assert "result" in started
            sent = [
                m for n in nodes.values() for m in n.received if m.get("method") == "thread/start"
            ]
            assert sent and all(m.get("params") == {} for m in sent)

    run(go())


def test_an_unknown_thread_goes_to_the_locator_and_a_stranger_from_it_is_not_followed():
    async def go():
        async def locate(thread_id):
            return {"b1": "B", "x": "Z"}.get(thread_id)

        nodes, rig = make(locate=locate)
        async with rig:
            await rig.start()
            found = await rig.driver.call("thread/read", {"threadId": "b1"})
            assert found["result"]["thread"]["node"] == "B"
            stranger = await rig.driver.call("thread/read", {"threadId": "x"})
            assert stranger["error"]["message"] == "thread not found"
            assert "Z" not in rig.opened
            home = await rig.driver.call("thread/read", {"threadId": "nobody"})
            assert home["error"]["message"] == "thread not found"
            assert not [
                m for m in nodes["B"].received if m.get("params", {}).get("threadId") == "nobody"
            ]

    run(go())


def test_requests_without_a_thread_id_go_to_the_home_node_whatever_the_thread_map_says():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            for method in ("fs/readFile", "command/exec", "config/read", "model/list"):
                await rig.driver.call(method, {})
            assert not [m for m in nodes["B"].received if m.get("method") in ("fs/readFile",)]
            answer = await rig.driver.call("fs/readFile", {"path": "/p"})
            assert answer["result"] == {"node": "A"}

    run(go())


def test_a_node_cannot_take_over_or_forge_a_thread_another_node_holds():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            nodes["B"].threads.append(thread("a1", 999))
            again = await rig.driver.call("thread/list", {"limit": 10})
            assert ids(again).count("a1") == 1
            assert next(i for i in again["result"]["data"] if i["id"] == "a1")["createdAt"] == 10
            read = await rig.driver.call("thread/read", {"threadId": "a1"})
            assert read["result"]["thread"]["node"] == "A"
            link = nodes["B"].links[0]
            await link.send({"method": "turn/started", "params": {"threadId": "a1"}})
            await link.send({"method": "thread/started", "params": {"thread": {"id": "a2"}}})
            await link.send({"method": "turn/started", "params": {"threadId": "b1"}})
            mine = await rig.driver.until(lambda m: m.get("method") == "turn/started")
            assert mine["params"]["threadId"] == "b1"
            assert not [
                m for m in rig.driver.seen if m.get("method") in ("turn/started", "thread/started")
            ]

    run(go())


def test_a_thread_notification_goes_through_from_its_holder_and_thread_started_teaches_the_map():
    async def go():
        async def place(params):
            return "B"

        _nodes, rig = make(place=place)
        async with rig:
            await rig.start()
            started = await rig.driver.call("thread/start", {})
            await rig.driver.until(lambda m: m.get("method") == "thread/started")
            await rig.driver.call("test/notify", {"threadId": started["result"]["thread"]["id"]})
            note = await rig.driver.until(lambda m: m.get("method") == "turn/started")
            assert note["params"]["threadId"] == started["result"]["thread"]["id"]

    run(go())


# -- lists --------------------------------------------------------------------------------------


def test_merged_thread_list_pages_in_codex_order_without_gaps_or_repeats():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            collected, cursor, pages = [], None, 0
            while True:
                params = {"limit": 2, **({"cursor": cursor} if cursor else {})}
                answer = await rig.driver.call("thread/list", params)
                collected += ids(answer)
                cursor = answer["result"]["nextCursor"]
                pages += 1
                if cursor is None:
                    break
                assert pages < 10
            assert collected == ["b3", "a3", "b2", "a2", "b1", "a1"]
            assert pages == 3

    run(go())


def test_merged_list_honours_sort_key_and_direction_and_uneven_nodes():
    async def go():
        nodes = {
            "A": SimNode(
                "A",
                [{"id": f"a{i}", "createdAt": i * 10, "updatedAt": 1000 - i} for i in range(1, 8)],
            ),
            "B": SimNode("B", [{"id": "b1", "createdAt": 35, "updatedAt": 5000}]),
        }
        nodes, rig = make(nodes)
        async with rig:
            await rig.start()
            got, cursor = [], None
            while True:
                params = {
                    "limit": 3,
                    "sortDirection": "asc",
                    **({"cursor": cursor} if cursor else {}),
                }
                answer = await rig.driver.call("thread/list", params)
                got += ids(answer)
                cursor = answer["result"]["nextCursor"]
                if cursor is None:
                    break
            assert got == ["a1", "a2", "a3", "b1", "a4", "a5", "a6", "a7"]
            by_update = await rig.driver.call("thread/list", {"limit": 2, "sortKey": "updated_at"})
            assert ids(by_update) == ["b1", "a1"]

    run(go())


def test_the_loaded_list_merges_ids_and_its_cursor_is_not_valid_for_another_method():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            first = await rig.driver.call("thread/loaded/list", {"limit": 4})
            assert first["result"]["data"] == ["a1", "a2", "a3", "b1"]
            rest = await rig.driver.call(
                "thread/loaded/list", {"limit": 4, "cursor": first["result"]["nextCursor"]}
            )
            assert rest["result"]["data"] == ["b2", "b3"]
            assert rest["result"]["nextCursor"] is None
            wrong = await rig.driver.call("thread/list", {"cursor": first["result"]["nextCursor"]})
            assert wrong["error"]["code"] == mgr.INVALID_REQUEST

    run(go())


@pytest.mark.parametrize("cursor", ["", "x", "AAAA", 7, ["a"], "A" * 70000])
def test_a_cursor_the_router_did_not_issue_is_refused(cursor):
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/list", {"cursor": cursor})
            assert answer["error"]["code"] == mgr.INVALID_REQUEST

    run(go())


def test_a_tampered_cursor_is_refused():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            first = await rig.driver.call("thread/list", {"limit": 1})
            cursor = first["result"]["nextCursor"]
            flipped = cursor[:-2] + ("AA" if cursor[-2:] != "AA" else "BB")
            answer = await rig.driver.call("thread/list", {"limit": 1, "cursor": flipped})
            assert answer["error"]["code"] == mgr.INVALID_REQUEST

    run(go())


def test_a_cursor_of_another_connection_is_refused():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            first = await rig.driver.call("thread/list", {"limit": 1})
        _nodes2, rig2 = make()
        async with rig2:
            await rig2.start()
            answer = await rig2.driver.call(
                "thread/list", {"limit": 1, "cursor": first["result"]["nextCursor"]}
            )
            assert answer["error"]["code"] == mgr.INVALID_REQUEST

    run(go())


@pytest.mark.parametrize("limit", [0, -1, "5", True, 1.5])
def test_a_bad_limit_is_refused(limit):
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/list", {"limit": limit})
            assert answer["error"]["code"] == mgr.INVALID_PARAMS

    run(go())


def test_a_node_that_is_down_is_left_out_of_a_list_and_its_threads_answer_with_an_error():
    async def go():
        _nodes, rig = make(broken={"B"})
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/list", {"limit": 10})
            assert ids(answer) == ["a3", "a2", "a1"]
            lost = await rig.driver.call("thread/search", {"query": "x"})
            assert "result" in lost

    run(go())


def test_a_list_answered_by_no_node_is_an_error_not_an_empty_page():
    async def go():
        nodes, rig = make(broken={"B"})
        async with rig:
            await rig.start()
            nodes["A"].page = lambda params, thread: {"data": "nope"}
            answer = await rig.driver.call("thread/list", {})
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR

    run(go())


def test_a_node_error_on_a_list_reaches_the_client_when_no_node_gave_a_page():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()

            async def refuse(link, method, message):
                if "id" not in message:
                    return
                code = -32602 if method == "thread/list" else -32601
                await link.send({"id": message["id"], "error": {"code": code, "message": "bad"}})

            for node in nodes.values():
                node.handle = refuse
            answer = await rig.driver.call("thread/list", {})
            assert answer["error"] == {"code": -32602, "message": "bad"}

    run(go())


def test_a_node_in_the_middle_of_a_page_that_stays_silent_is_left_out_after_the_timeout():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            real = nodes["B"].handle

            async def mute(link, method, message):
                if method == "thread/list":
                    return
                await real(link, method, message)

            nodes["B"].handle = mute
            answer = await rig.driver.call("thread/list", {"limit": 10})
            assert ids(answer) == ["a3", "a2", "a1"]

    run(go())


# -- server requests ----------------------------------------------------------------------------


def test_server_request_ids_of_two_nodes_never_meet_and_answers_go_back_once():
    async def go():
        async def place(params):
            return params.get("node")

        nodes, rig = make(place=place)
        async with rig:
            await rig.start()
            a = (await rig.driver.call("thread/start", {"node": "A"}))["result"]["thread"]["id"]
            b = (await rig.driver.call("thread/start", {"node": "B"}))["result"]["thread"]["id"]
            await rig.driver.call("turn/start", {"threadId": a})
            await rig.driver.call("turn/start", {"threadId": b})
            first = await rig.driver.until(
                lambda m: m.get("method") == "item/commandExecution/requestApproval"
            )
            second = await rig.driver.until(
                lambda m: m.get("method") == "item/commandExecution/requestApproval"
            )
            assert {first["id"], second["id"]} == {1, 2}
            assert {first["params"]["threadId"], second["params"]["threadId"]} == {a, b}
            for request in (first, second):
                await rig.driver.send({"id": request["id"], "result": {"decision": "accept"}})
            await asyncio.sleep(0.1)
            for node in nodes.values():
                assert [m["id"] for m in node.answers] == [1]
                assert node.answers[0]["result"] == {"decision": "accept"}
            resolved = [m for m in rig.driver.seen if m.get("method") == "serverRequest/resolved"]
            while len(resolved) < 2:
                resolved.append(
                    await rig.driver.until(lambda m: m.get("method") == "serverRequest/resolved")
                )
            assert {m["params"]["requestId"] for m in resolved} == {1, 2}
            await rig.driver.send({"id": 1, "result": {"decision": "again"}})
            await asyncio.sleep(0.1)
            assert sum(len(n.answers) for n in nodes.values()) == 2

    run(go())


def test_resolved_without_an_answer_from_this_client_is_mapped_and_a_late_answer_is_dropped():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("turn/start", {"threadId": "a1"})
            request = await rig.driver.until(
                lambda m: m.get("method") == "item/commandExecution/requestApproval"
            )
            await rig.driver.call("test/resolve", {})
            resolved = await rig.driver.until(lambda m: m.get("method") == "serverRequest/resolved")
            assert resolved["params"]["requestId"] == request["id"]
            await rig.driver.send({"id": request["id"], "result": {}})
            await asyncio.sleep(0.1)
            assert nodes["A"].answers == []

    run(go())


def test_an_answer_or_a_resolved_for_an_id_nobody_asked_is_dropped():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.send({"id": 77, "result": {}})
            await rig.driver.send({"id": "x", "result": {}})
            await (
                nodes["A"]
                .links[0]
                .send(
                    {
                        "method": "serverRequest/resolved",
                        "params": {"threadId": "a1", "requestId": 9},
                    }
                )
            )
            await asyncio.sleep(0.1)
            assert nodes["A"].answers == []
            assert [m for m in rig.driver.seen if m.get("method") == "serverRequest/resolved"] == []

    run(go())


def test_the_same_server_request_id_twice_from_one_node_is_not_forwarded_twice():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            link = nodes["A"].links[0]
            request = {
                "id": 5,
                "method": "item/fileChange/requestApproval",
                "params": {"threadId": "a1"},
            }
            await link.send(request)
            await link.send(request)
            first = await rig.driver.until(
                lambda m: m.get("method") == "item/fileChange/requestApproval"
            )
            await asyncio.sleep(0.1)
            assert first["id"] == 1
            assert [
                m for m in rig.driver.seen if m.get("method") == "item/fileChange/requestApproval"
            ] == []

    run(go())


def test_a_server_request_for_a_thread_of_another_node_is_not_forwarded():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            await (
                nodes["B"]
                .links[0]
                .send(
                    {
                        "id": 3,
                        "method": "item/fileChange/requestApproval",
                        "params": {"threadId": "a1"},
                    }
                )
            )
            await asyncio.sleep(0.1)
            assert rig.driver.seen == [
                m for m in rig.driver.seen if m.get("method") != "item/fileChange/requestApproval"
            ]

    run(go())


def test_the_server_request_table_is_bounded(monkeypatch):
    async def go():
        monkeypatch.setattr(mgr, "MAX_SERVER_REQUESTS", 2)
        nodes, rig = make()
        async with rig:
            await rig.start()
            link = nodes["A"].links[0]
            for number in (1, 2, 3):
                await link.send(
                    {"id": number, "method": "item/fileChange/requestApproval", "params": {}}
                )
            await asyncio.sleep(0.1)
            refused = [m for m in nodes["A"].answers if "error" in m]
            assert [m["id"] for m in refused] == [3]
            assert refused[0]["error"]["code"] == mgr.OVERLOADED

    run(go())


# -- notifications ------------------------------------------------------------------------------


def test_global_notifications_arrive_once_from_the_home_node_only():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 3})
            await asyncio.sleep(0.1)
            await rig.driver.call("fs/readFile", {})
            warnings = [
                m
                for m in rig.driver.seen
                if m.get("method") in ("configWarning", "account/updated")
            ]
            assert sorted(m["method"] for m in warnings) == ["account/updated", "configWarning"]
            assert all(m["params"] == {"from": "A"} for m in warnings)
            await (
                nodes["B"]
                .links[0]
                .send({"method": "remoteControl/status/changed", "params": {"host": "secret"}})
            )
            await asyncio.sleep(0.1)
            assert "secret" not in json.dumps(rig.driver.seen)

    run(go())


# -- failures: fail closed ----------------------------------------------------------------------


def test_a_request_for_a_thread_on_a_node_that_cannot_be_opened_is_an_error_and_goes_nowhere_else():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            rig.broken.add("B")
            await nodes["B"].links[0].close()
            await asyncio.sleep(0.1)
            answer = await rig.driver.call("thread/read", {"threadId": "b1"})
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR
            assert not [
                m for m in nodes["A"].received if m.get("params", {}).get("threadId") == "b1"
            ]

    run(go())


def test_pending_requests_of_a_lost_node_are_answered_and_the_connection_goes_on():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            await rig.driver.send(
                {"id": 50, "method": "test/silence", "params": {"threadId": "b1"}}
            )
            await asyncio.sleep(0.1)
            await nodes["B"].links[0].close()
            lost = await rig.driver.answer(50)
            assert lost["error"]["code"] == mgr.INTERNAL_ERROR
            assert (await rig.driver.call("fs/readFile", {}))["result"] == {"node": "A"}

    run(go())


def test_when_the_home_node_dies_the_client_stays_and_home_requests_answer_the_pause():
    async def go():
        nodes, rig = make()
        rig.router.settings.redial = (5.0,)
        async with rig:
            await rig.start()
            rig.broken.add("A")
            await nodes["A"].links[0].close()
            await until_paused(rig, "A")
            answer = await rig.driver.call("fs/readFile", {"path": "x"})
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR
            assert "Paused: node A is unreachable" in answer["error"]["message"]
            assert not rig.task.done()

    run(go())


def test_a_home_node_that_cannot_be_opened_closes_the_client_without_serving_it():
    async def go():
        _nodes, rig = make(broken={"A"})
        async with rig:
            assert await rig.driver.get() is None
            await asyncio.wait_for(rig.task, 5)
            assert rig.opened == ["A"]

    run(go())


def test_a_node_that_refuses_the_replayed_handshake_is_not_used():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()

            async def refuse(link, method, message):
                if "id" not in message:
                    return
                await link.send({"id": message["id"], "error": {"code": -32000, "message": "no"}})

            nodes["B"].handle = refuse
            answer = await rig.driver.call("thread/list", {"limit": 10})
            assert ids(answer) == ["a3", "a2", "a1"]
            assert "B" not in rig.router.upstreams

    run(go())


def test_the_client_going_away_closes_every_upstream():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
        await asyncio.sleep(0.1)
        for node in nodes.values():
            assert all(link.closed or link.peer.closed for link in node.links)

    run(go())


def test_a_message_that_is_not_a_valid_request_is_refused_and_the_connection_goes_on():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            driver = rig.driver
            await driver.send({"id": 10, "method": "fs/readFile", "params": [1]})
            assert (await driver.answer(10))["error"]["code"] == mgr.INVALID_PARAMS
            await driver.send({"id": True, "method": "fs/readFile"})
            assert (await driver.reply())["error"]["code"] == mgr.INVALID_REQUEST
            await driver.send({"id": f"{mgr.INTERNAL_PREFIX}1", "method": "fs/readFile"})
            assert (await driver.reply())["error"]["code"] == mgr.INVALID_REQUEST
            await driver.send({"id": 11, "method": 5})
            assert (await driver.reply())["error"]["code"] == mgr.INVALID_REQUEST
            await driver.send({"id": 12})
            assert (await driver.reply())["error"]["code"] == mgr.INVALID_REQUEST
            rig.client_link.peer.inbox.put_nowait(ValueError("bad"))
            assert (await driver.reply())["error"]["code"] == mgr.PARSE_ERROR
            assert (await driver.call("fs/readFile", {}))["result"] == {"node": "A"}

    run(go())


def test_a_request_id_in_use_is_refused_and_a_flood_gets_the_overload_error(monkeypatch):
    async def go():
        monkeypatch.setattr(mgr, "MAX_PENDING", 3)
        _nodes, rig = make()
        async with rig:
            await rig.start()
            driver = rig.driver
            await driver.send({"id": 20, "method": "test/silence", "params": {}})
            await driver.send({"id": 20, "method": "fs/readFile", "params": {}})
            assert (await driver.reply())["error"]["message"] == "Request id already in use"
            await driver.send({"id": 21, "method": "test/silence", "params": {}})
            await driver.send({"id": 22, "method": "test/silence", "params": {}})
            await driver.send({"id": 23, "method": "fs/readFile", "params": {}})
            flood = await driver.reply()
            assert flood["id"] == 23
            assert flood["error"]["code"] == mgr.OVERLOADED

    run(go())


def test_the_ids_the_client_uses_come_back_unchanged_whatever_their_type():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            assert (await rig.driver.call("fs/readFile", {}, ident="req-a"))["id"] == "req-a"
            assert (await rig.driver.call("fs/readFile", {}, ident=0))["id"] == 0
            assert (await rig.driver.call("thread/list", {}, ident="list-1"))["id"] == "list-1"
            sent = [m["id"] for m in nodes["A"].received if m.get("method") == "fs/readFile"]
            assert sent == ["req-a", 0]

    run(go())


# -- T4-T9 on one node: the router is transparent ------------------------------------------------


def test_with_one_node_behind_it_the_router_changes_nothing_but_the_host_path():
    async def go():
        _nodes, rig = make({"A": SimNode("A", [thread("a1", 10), thread("a2", 20)])})
        async with rig:
            answer = await rig.start()
            assert answer["result"]["userAgent"] == "sim-A"
            started = await rig.driver.call("thread/start", {})
            assert started["result"]["thread"]["id"] == "A-new1"
            listing = await rig.driver.call("thread/list", {"limit": 10})
            assert ids(listing) == ["A-new1", "a2", "a1"]
            assert listing["result"]["nextCursor"] is None
            await rig.driver.call("turn/start", {"threadId": "a1"})
            request = await rig.driver.until(
                lambda m: m.get("method") == "item/commandExecution/requestApproval"
            )
            assert request["id"] == 1
            await rig.driver.send({"id": 1, "result": {"decision": "accept"}})
            resolved = await rig.driver.until(lambda m: m.get("method") == "serverRequest/resolved")
            assert resolved["params"]["requestId"] == 1
            assert (await rig.driver.call("fs/readFile", {}))["result"] == {"node": "A"}
            assert rig.opened == ["A"]

    run(go())


def test_two_clients_share_nothing_through_the_router():
    async def go():
        nodes = {"A": SimNode("A", [thread("a1", 10)]), "B": SimNode("B", [thread("b1", 20)])}
        one = Rig(nodes)
        two = Rig(nodes)
        async with one, two:
            await one.start()
            await two.start()
            first = await one.driver.call("thread/list", {"limit": 1})
            with_other = await two.driver.call(
                "thread/list", {"limit": 1, "cursor": first["result"]["nextCursor"]}
            )
            assert with_other["error"]["code"] == mgr.INVALID_REQUEST
            await one.driver.call("turn/start", {"threadId": "a1"})
            await one.driver.until(
                lambda m: m.get("method") == "item/commandExecution/requestApproval"
            )
            await two.driver.send({"id": 1, "result": {"decision": "accept"}})
            await asyncio.sleep(0.1)
            assert nodes["A"].answers == []

    run(go())


# -- the units ----------------------------------------------------------------------------------


def test_cursor_round_trip_and_method_binding():
    cursor = mgr.Cursor(b"k" * 32)
    text = cursor.encode("thread/list", {"A": "3", "B": "done"}, [-5.0, ["a1"]], 2)
    assert cursor.decode("thread/list", text) == ({"A": "3", "B": "done"}, [-5.0, ["a1"]], 2)
    assert cursor.decode("thread/search", text) is None
    assert mgr.Cursor(b"j" * 32).decode("thread/list", text) is None
    bad = cursor.encode("thread/list", {"A": None}, [1], 2)
    assert cursor.decode("thread/list", bad) is None


@pytest.mark.parametrize("value", [True, False, 1.5, None, [], {}])
def test_only_integers_and_strings_are_request_ids(value):
    assert mgr.key_of(value) is None
    assert mgr.key_of(3) == ("i", 3)
    assert mgr.key_of("3") == ("s", "3")


# -- the WebSocket codec ------------------------------------------------------------------------


async def ws_pair():
    """A connected pair of streams on loopback: (server link, client link, cleanup)."""
    got: asyncio.Future = asyncio.get_running_loop().create_future()

    async def accept(reader, writer):
        got.set_result((reader, writer))

    server = await asyncio.start_server(accept, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    client_reader, client_writer = await asyncio.open_connection("127.0.0.1", port)
    server_reader, server_writer = await got
    links = (
        mgr.WsLink(server_reader, server_writer, True),
        mgr.WsLink(client_reader, client_writer, False),
    )

    async def cleanup():
        for link in links:
            await link.close()
        server.close()

    return links[0], links[1], cleanup, (server_reader, server_writer, client_reader, client_writer)


def test_ws_link_carries_messages_both_ways_with_masking_from_the_client():
    async def go():
        server, client, cleanup, _ = await ws_pair()
        try:
            await client.send({"id": 1, "method": "x", "params": {"s": "é" * 70000}})
            assert (await server.recv())["params"]["s"] == "é" * 70000
            await server.send({"id": 1, "result": {}})
            assert await client.recv() == {"id": 1, "result": {}}
        finally:
            await cleanup()

    run(go())


def test_ws_link_answers_a_ping_reads_fragments_and_ends_at_a_close():
    async def go():
        server, client, cleanup, _ = await ws_pair()
        try:
            client.writer.write(client.frame(0x9, b"hi"))
            body = json.dumps({"id": 2}).encode()
            half = len(body) // 2
            first = bytearray(client.frame(0x1, body[:half]))
            first[0] &= 0x7F
            client.writer.write(bytes(first))
            client.writer.write(client.frame(0x0, body[half:]))
            await client.writer.drain()
            assert await server.recv() == {"id": 2}
            assert await client.read_frame() == (True, 0xA, b"hi")
            client.writer.write(client.frame(0x8, struct.pack(">H", 1000)))
            assert await server.recv() is None
        finally:
            await cleanup()

    run(go())


@pytest.mark.parametrize(
    "raw",
    [
        b"\xc1\x80\0\0\0\0",  # reserved bit set
        b"\x81\x01\0",  # unmasked frame from a client
        b"\x82\x80\0\0\0\0",  # binary
        b"\x80\x80\0\0\0\0",  # continuation with nothing begun
        b"\x09\x80\0\0\0\0",  # fragmented control frame
        b"\x81\xff" + struct.pack(">Q", mgr.MAX_MESSAGE + 1) + b"\0\0\0\0",  # too large
        b"\x01\x80\0\0\0\0\x01\x80\0\0\0\0",  # a new text frame inside a fragmented one
    ],
)
def test_ws_link_refuses_what_the_protocol_forbids(raw):
    async def go():
        server, client, cleanup, _streams = await ws_pair()
        try:
            client.writer.write(raw)
            await client.writer.drain()
            with pytest.raises(ValueError):
                await server.recv()
        finally:
            await cleanup()

    run(go())


@pytest.mark.parametrize("text", [b"[1]", b"\xff\xfe", b"{not json", b"5"])
def test_ws_link_refuses_text_that_is_not_a_json_object(text):
    async def go():
        server, client, cleanup, _ = await ws_pair()
        try:
            client.writer.write(client.frame(0x1, text))
            await client.writer.drain()
            with pytest.raises(ValueError):
                await server.recv()
        finally:
            await cleanup()

    run(go())


def test_a_router_over_websocket_links_serves_a_client():
    async def go():
        server, client, cleanup, _ = await ws_pair()
        node = SimNode("A", [thread("a1", 10)])

        async def opener(name):
            return await node.open()

        router = mgr.Router(server, mgr.Settings("A", frozenset({"A"}), opener, node_timeout=1.0))
        task = asyncio.ensure_future(router.run())
        try:
            await client.send({"id": 1, "method": "initialize", "params": {}})
            assert (await client.recv())["result"]["codexHome"] == mgr.FIXED_CODEX_HOME
            await client.send({"id": 2, "method": "thread/list", "params": {}})
            assert (await client.recv())["result"]["data"][0]["id"] == "a1"
        finally:
            await client.close()
            await asyncio.wait_for(task, 5)
            await cleanup()

    run(go())


def test_an_initialized_sent_without_waiting_for_the_answer_still_reaches_every_node():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.driver.send({"id": 1, "method": "initialize", "params": {}})
            await rig.driver.send({"method": "initialized"})
            await rig.driver.answer(1)
            await rig.driver.call("thread/list", {"limit": 5})
            await asyncio.sleep(0.1)
            for node in nodes.values():
                assert "initialized" in [m.get("method") for m in node.received]

    run(go())


def test_a_node_that_answers_thread_start_with_a_thread_another_node_holds_is_refused():
    async def go():
        async def place(params):
            return "B"

        nodes, rig = make(place=place)
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            nodes["B"].count = 0
            nodes["A"].threads.append(thread("B-new1", 1))
            await rig.driver.call("thread/list", {"limit": 10})
            started = await rig.driver.call("thread/start", {})
            assert started["error"]["code"] == mgr.INTERNAL_ERROR
            assert "result" not in started

    run(go())


def test_a_home_node_outside_the_node_set_closes_the_client_and_opens_nothing():
    async def go():
        nodes = {"A": SimNode("A")}
        rig = Rig(nodes, home="Z")
        async with rig:
            assert await rig.driver.get() is None
            await asyncio.wait_for(rig.task, 5)
            assert rig.opened == []

    run(go())


def test_the_router_refuses_to_open_a_node_outside_its_set():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            with pytest.raises(ConnectionError):
                await rig.router.upstream("stranger")
            assert "stranger" not in rig.opened

    run(go())


@pytest.mark.parametrize("hook", ["place", "locate"])
def test_a_hook_that_returns_an_unhashable_value_means_the_home_node(hook):
    async def go():
        async def odd(*_args):
            return ["B"]

        _nodes, rig = make(**{hook: odd})
        async with rig:
            await rig.start()
            if hook == "place":
                answer = await rig.driver.call("thread/start", {})
                assert answer["result"]["thread"]["id"].startswith("A-")
            else:
                answer = await rig.driver.call("thread/read", {"threadId": "b1"})
                assert answer["error"]["message"] == "thread not found"

    run(go())


@pytest.mark.parametrize("method", ["thread/list", "thread/loaded/list", "thread/search"])
def test_no_list_shows_a_thread_another_node_holds(method):
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            # A no longer lists a1; only B (which does not hold it) does, and it sorts first.
            nodes["A"].threads = [item for item in nodes["A"].threads if item["id"] != "a1"]
            nodes["B"].threads.append(thread("a1", 999))
            answer = await rig.driver.call(method, {"limit": 20})
            listed = [mgr.Order.identity(method, item) for item in answer["result"]["data"]]
            assert "a1" not in listed
            assert "b1" in listed

    run(go())


@pytest.mark.parametrize("method", ["thread/list", "thread/loaded/list", "thread/search"])
def test_admit_refuses_an_id_mapped_to_another_node_and_takes_the_holders_own(method):
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            router = rig.router
            router.threads["a1"] = "A"
            position = mgr.Order.sorter(method, {})
            forged = {
                "thread/loaded/list": "a1",
                "thread/list": {"id": "a1", "createdAt": 1},
                "thread/search": {"thread": {"id": "a1", "createdAt": 1}, "snippet": "s"},
            }[method]
            assert router.admit("B", method, forged, None, position) is False
            assert router.admit("A", method, forged, None, position) is True

    run(go())


def test_nothing_from_a_node_in_its_handshake_reaches_the_client():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            held = mgr.Upstream("B", QueueLink())
            blocked = ("warning", "turn/started", "item/fileChange/requestApproval")

            async def speak():
                await rig.router.node_notification(held, "turn/started", {"threadId": "b1"})
                for params in ({"threadId": "b1"}, {}):
                    message = {
                        "id": 4,
                        "method": "item/fileChange/requestApproval",
                        "params": params,
                    }
                    await rig.router.node_request(held, "item/fileChange/requestApproval", message)

            await speak()
            await asyncio.sleep(0.05)
            rig.driver.drain()
            assert [m for m in rig.driver.seen if m.get("method") in blocked] == []
            held.ready = True
            await speak()
            first = await rig.driver.until(lambda m: m.get("method") == "turn/started")
            assert first["params"]["threadId"] == "b1"
            request = await rig.driver.until(
                lambda m: m.get("method") == "item/fileChange/requestApproval"
            )
            assert request["params"] == {"threadId": "b1"}

    run(go())


def test_a_second_node_may_only_notify_about_threads_it_holds():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            link = _nodes["B"].links[0]
            await link.send({"method": "warning", "params": {"message": "no thread"}})
            await link.send({"method": "turn/started", "params": {"threadId": "unmapped"}})
            await link.send({"method": "turn/started", "params": {"threadId": "b2"}})
            seen = await rig.driver.until(lambda m: m.get("method") == "turn/started")
            assert seen["params"]["threadId"] == "b2"
            await asyncio.sleep(0.05)
            assert [
                m for m in rig.driver.seen if m.get("method") in ("warning", "turn/started")
            ] == []
            await _nodes["A"].links[0].send({"method": "warning", "params": {"message": "home"}})
            assert (await rig.driver.until(lambda m: m.get("method") == "warning"))["params"][
                "message"
            ] == "home"

    run(go())


# -- the shapes of rust-v0.158.0 (app-server-protocol v2 thread.rs) ----------------------------


def test_a_search_result_is_a_thread_with_a_snippet_and_merges_in_the_sort_order():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/search", {"limit": 4})
            data = answer["result"]["data"]
            assert [item["thread"]["id"] for item in data] == ["b3", "a3", "b2", "a2"]
            assert all(set(item) == {"thread", "snippet"} for item in data)
            assert isinstance(answer["result"]["backwardsCursor"], str)
            assert (
                "backwardsCursor"
                not in (await rig.driver.call("thread/loaded/list", {"limit": 2}))["result"]
            )

    run(go())


def test_a_search_page_in_the_old_id_and_score_shape_is_not_taken_from_a_node():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            nodes["B"].search_override = {"data": [{"id": "b9", "score": 3}], "nextCursor": None}
            answer = await rig.driver.call("thread/search", {"limit": 10})
            listed = [item["thread"]["id"] for item in answer["result"]["data"]]
            assert listed and all(name.startswith("a") for name in listed)

    run(go())


@pytest.mark.parametrize(
    "params",
    [
        {"sortKey": "updatedAt"},
        {"sortKey": "bogus"},
        {"sortKey": 3},
        {"sortKey": []},
        {"sortKey": {}},
        {"sortDirection": []},
        {"sortDirection": "DESC"},
        {"sortDirection": "up"},
    ],
)
@pytest.mark.parametrize("method", ["thread/list", "thread/search"])
def test_a_sort_value_outside_codexs_enums_is_refused_before_any_node_is_asked(method, params):
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            while not any(m.get("method") == "initialized" for m in nodes["A"].received):
                await asyncio.sleep(0.01)  # the handshake's `initialized` has reached the home node
            before = [len(node.received) for node in nodes.values()]
            answer = await rig.driver.call(method, params)
            assert answer["error"]["code"] == mgr.INVALID_PARAMS
            assert [len(node.received) for node in nodes.values()] == before

    run(go())


def test_recency_sorts_by_recency_at_and_a_missing_one_falls_back_to_updated_at():
    async def go():
        nodes = {
            "A": SimNode("A", [{"id": "a1", "createdAt": 1, "updatedAt": 50, "recencyAt": 10}]),
            "B": SimNode("B", [{"id": "b1", "createdAt": 2, "updatedAt": 20, "recencyAt": None}]),
        }
        nodes, rig = make(nodes)
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/list", {"sortKey": "recency_at"})
            assert ids(answer) == ["b1", "a1"]  # a1's 10 against b1's fallback, its updatedAt 20
            answer = await rig.driver.call(
                "thread/list", {"sortKey": "recency_at", "sortDirection": "asc"}
            )
            assert ids(answer) == ["a1", "b1"]

    run(go())


async def section_pages(rig, limit):
    got, cursor = [], None
    for _ in range(20):
        params = {"sortKey": "section_position", "limit": limit}
        if cursor:
            params["cursor"] = cursor
        answer = await rig.driver.call("thread/list", params)
        got += ids(answer)
        cursor = answer["result"]["nextCursor"]
        if cursor is None:
            break
    return got


def test_a_section_position_list_is_a_round_robin_of_every_node_paged_without_gaps():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            for limit in (1, 2, 4, 25):
                got = await section_pages(rig, limit)
                # the nth of every node before the n+1th of any, nodes by id; each node's own order
                assert got == ["a3", "b3", "a2", "b2", "a1", "b1"], limit

    run(go())


def test_a_section_position_round_robin_with_uneven_nodes_loses_and_repeats_nothing():
    async def go():
        nodes = {
            "A": SimNode("A", [thread(f"a{i}", i) for i in range(1, 6)]),
            "B": SimNode("B", [thread("b1", 100)]),
        }
        _nodes, rig = make(nodes)
        async with rig:
            await rig.start()
            got = await section_pages(rig, 2)
            assert got == ["a5", "b1", "a4", "a3", "a2", "a1"]

    run(go())


@pytest.mark.parametrize("method", ["thread/search", "thread/loaded/list"])
def test_section_position_is_a_thread_list_sort_only(method):
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position"}
            if method == "thread/search":
                params["query"] = "x"
            answer = await rig.driver.call(method, params)
            if method == "thread/loaded/list":
                assert "result" in answer  # the loaded list takes no sort key at all
            else:
                assert answer["error"]["code"] == -32602

    run(go())


def test_a_section_position_cursor_is_not_a_position_of_a_list_of_another_sort():
    async def go():
        _nodes, rig = make()
        async with rig:
            await rig.start()
            first = await rig.driver.call(
                "thread/list", {"sortKey": "section_position", "limit": 1}
            )
            cursor = first["result"]["nextCursor"]
            # the same cursor on a list of the other sort is not a position of that list
            answer = await rig.driver.call("thread/list", {"limit": 1, "cursor": cursor})
            assert answer["error"]["code"] == -32600

    run(go())


def test_threads_tied_on_one_second_are_not_lost_or_repeated_across_pages():
    """A node orders a tie by its own finer clock, not by id: the boundary names the ids taken."""

    def in_own_order(node):
        def page(params, thread):
            start = int(params.get("cursor") or 0)
            limit = params.get("limit", 25)
            chunk = node.threads[start : start + limit]
            more = start + limit < len(node.threads)
            return {"data": chunk, "nextCursor": str(start + limit) if more else None}

        return page

    async def go():
        nodes = {
            "A": SimNode("A", [thread("z", 5), thread("a", 5), thread("m", 5)]),
            "B": SimNode("B", [thread("y", 5), thread("b", 5)]),
        }
        for node in nodes.values():
            node.page = in_own_order(node)
        nodes, rig = make(nodes)
        async with rig:
            await rig.start()
            got, cursor = [], None
            for _ in range(20):
                params = {"limit": 1, **({"cursor": cursor} if cursor else {})}
                answer = await rig.driver.call("thread/list", params)
                got += ids(answer)
                cursor = answer["result"]["nextCursor"]
                if cursor is None:
                    break
            assert sorted(got) == ["a", "b", "m", "y", "z"]

    run(go())


def test_a_boundary_is_a_stamp_and_a_bounded_list_of_ids_and_nothing_else():
    assert mgr.Order.boundary_ok([5.0, ["a"]])
    for bad in ([5.0, []], [5.0, [1]], [True, ["a"]], ["x", ["a"]], [5.0], [5.0, ["a"] * 1001]):
        assert not mgr.Order.boundary_ok(bad)
    with pytest.raises(ValueError, match="share one timestamp"):
        last = None
        for index in range(mgr.MAX_TIED + 1):
            last = mgr.Order.mark("thread/list", last, (-5.0, f"t{index}"))


def test_a_section_position_cursor_stays_valid_when_a_node_misses_the_first_page():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            real = nodes["B"].handle

            async def mute(link, method, message):
                if method == "thread/list":
                    return
                await real(link, method, message)

            nodes["B"].handle = mute
            params = {"sortKey": "section_position", "limit": 1}
            first = await rig.driver.call("thread/list", params)
            assert ids(first) == ["a3"]
            cursor = first["result"]["nextCursor"]
            assert cursor is not None
            nodes["B"].handle = real  # B is back for page two
            second = await rig.driver.call("thread/list", {**params, "cursor": cursor})
            assert "error" not in second
            assert ids(second) == ["b3"]

    run(go())


def test_a_section_position_continuation_with_a_smaller_limit_repeats_nothing():
    async def go():
        nodes = {
            "A": SimNode("A", [thread(f"a{i}", i) for i in range(1, 9)]),
            "B": SimNode("B", [thread(f"b{i}", 100 + i) for i in range(1, 9)]),
        }
        _nodes, rig = make(nodes)
        async with rig:
            await rig.start()
            got, cursor = [], None
            for limit in (4, 1, 1, 1, 1, 1, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2):
                params = {"sortKey": "section_position", "limit": limit}
                if cursor:
                    params["cursor"] = cursor
                answer = await rig.driver.call("thread/list", params)
                assert "error" not in answer
                got += ids(answer)
                cursor = answer["result"]["nextCursor"]
                if cursor is None:
                    break
            assert len(got) == 16
            assert len(set(got)) == 16

    run(go())


def test_ranked_cursor_beyond_the_hop_budget_finishes_at_limit_one():
    async def go():
        size = 2 * mgr.MAX_HOPS + 3
        nodes = {
            name: SimNode(name, [thread(f"{name}{i}", i) for i in range(size)])
            for name in ("A", "B")
        }
        expected = [f"{name}{i}" for i in reversed(range(size)) for name in nodes]
        _, rig = make(nodes)
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position", "limit": size - 1}
            page = await rig.driver.call("thread/list", params)
            got = ids(page)
            assert got == expected[: size - 1]
            for want in expected[size - 1 :]:
                cursor = page["result"]["nextCursor"]
                assert cursor
                page = await rig.driver.call(
                    "thread/list", {**params, "cursor": cursor, "limit": 1}
                )
                assert ids(page) == [want]
            assert page["result"]["nextCursor"] is None

    run(go())


def test_ranked_merge_waits_for_the_next_rank_on_a_short_upstream_page():
    async def go():
        nodes, rig = make()
        page = nodes["B"].page
        nodes["B"].page = lambda params, thread: page({**params, "limit": 1}, thread)
        async with rig:
            await rig.start()
            assert await section_pages(rig, 6) == ["a3", "b3", "a2", "b2", "a1", "b1"]

    run(go())


def test_an_overfull_upstream_page_is_refused_before_learning_or_delivering_its_rows():
    async def go():
        nodes, rig = make()
        nodes["B"].page = lambda params, thread: {"data": nodes["B"].threads, "nextCursor": None}
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/list", {"limit": 1})
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR
            assert "result" not in answer
            assert "b1" not in rig.router.threads

    run(go())


def test_a_cursor_too_large_to_resume_never_leaves_the_router():
    async def go():
        nodes, rig = make()
        nodes["A"].page = lambda params, thread: {
            "data": [nodes["A"].threads[0]],
            "nextCursor": "x" * 64000,
        }
        async with rig:
            await rig.start()
            answer = await rig.driver.call(
                "thread/list", {"sortKey": "section_position", "limit": 1}
            )
            assert "result" not in answer
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR

    run(go())


@pytest.mark.parametrize("changed", [{"sortDirection": "desc"}, {"archived": True}])
def test_a_ranked_cursor_from_a_different_query_is_refused_before_contact(changed):
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position", "limit": 1}
            page = await rig.driver.call("thread/list", params)
            before = [len(node.received) for node in nodes.values()]
            answer = await rig.driver.call(
                "thread/list", {**params, **changed, "cursor": page["result"]["nextCursor"]}
            )
            assert answer["error"]["code"] == mgr.INVALID_REQUEST
            assert before == [len(node.received) for node in nodes.values()]

    run(go())


@pytest.mark.parametrize(("sort", "opaque"), [({}, "done"), ({"sortKey": "section_position"}, "")])
def test_an_opaque_upstream_cursor_cannot_mean_that_a_node_is_exhausted(sort, opaque):
    async def go():
        nodes, rig = make({"A": SimNode("A", [thread("one", 2), thread("two", 1)])})

        def page(params, thread):
            offset = int("cursor" in params)
            if offset:
                assert params["cursor"] == opaque
            return {"data": [nodes["A"].threads[offset]], "nextCursor": None if offset else opaque}

        nodes["A"].page = page
        async with rig:
            await rig.start()
            params = {**sort, "limit": 1}
            first = await rig.driver.call("thread/list", params)
            assert ids(first) == ["one"]
            cursor = first["result"]["nextCursor"]
            assert cursor is not None
            last = await rig.driver.call("thread/list", {**params, "cursor": cursor})
            assert ids(last) == ["two"]
            assert last["result"]["nextCursor"] is None

    run(go())


def test_ranked_cursor_checkpoints_empty_upstream_pages_at_the_work_limit():
    async def go():
        nodes, rig = make({"A": SimNode("A", [thread("one", 1)])})

        def page(params, thread):
            offset = int(params.get("cursor", "0"))
            if offset < mgr.MAX_HOPS:
                return {"data": [], "nextCursor": str(offset + 1)}
            return {"data": nodes["A"].threads, "nextCursor": None}

        nodes["A"].page = page
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position", "limit": 1}
            first = await rig.driver.call("thread/list", params)
            assert ids(first) == []
            before = len(nodes["A"].received)
            last = await rig.driver.call(
                "thread/list", {**params, "cursor": first["result"]["nextCursor"]}
            )
            assert ids(last) == ["one"]
            assert last["result"]["nextCursor"] is None
            assert len(nodes["A"].received) == before + 1

    run(go())


@pytest.mark.parametrize("bad_cursor", ["repeat", "oversized"])
def test_a_bad_upstream_continuation_is_refused_before_admitting_rows(bad_cursor):
    async def go():
        nodes, rig = make({"A": SimNode("A", [thread("unexpected", 1)])})

        def page(params, thread):
            if "cursor" not in params:
                return {"data": [], "nextCursor": "again"}
            cursor = params["cursor"] if bad_cursor == "repeat" else "x" * 65537
            return {"data": nodes["A"].threads, "nextCursor": cursor}

        nodes["A"].page = page
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/list", {"sortKey": "section_position"})
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR
            assert "result" not in answer
            assert "unexpected" not in rig.router.threads

    run(go())


@pytest.mark.parametrize("method", ["thread/list", "thread/search", "thread/loaded/list"])
def test_sorted_merge_keeps_rows_beyond_a_short_upstream_page(method):
    async def go():
        nodes, rig = make()
        page = nodes["A"].page
        nodes["A"].page = lambda params, thread: page({**params, "limit": 1}, thread)
        async with rig:
            await rig.start()
            params = {"limit": 6}
            if method == "thread/search":
                params["query"] = "x"
            got = []
            for _ in range(6):
                result = (await rig.driver.call(method, params))["result"]
                for item in result["data"]:
                    got.append(mgr.Order.identity(method, item))
                if result["nextCursor"] is None:
                    break
                params["cursor"] = result["nextCursor"]
            assert result["nextCursor"] is None
            expected = ["b3", "a3", "b2", "a2", "b1", "a1"]
            assert got == (sorted(expected) if method == "thread/loaded/list" else expected)

    run(go())


@pytest.mark.parametrize(
    ("width", "place"),
    [
        (True, [None, 0, 0]),
        (0, [None, 0, 0]),
        (mgr.MAX_PAGE + 1, [None, 0, 0]),
        (1, [None, 1, 1]),
        (2, [None, 1, 0]),
        (2, [None, False, 0]),
    ],
)
def test_inconsistent_signed_page_state_is_refused_before_any_node_request(width, place):
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position"}
            codec = rig.router.cursor
            query = codec.query("thread/list", params)
            cursor = codec.encode(query, {"A": place, "B": mgr.DONE}, None, width)
            answer = await rig.driver.call("thread/list", {**params, "cursor": cursor})
            assert answer["error"]["code"] == mgr.INVALID_REQUEST
            assert not any(
                msg.get("method") == "thread/list"
                for node in nodes.values()
                for msg in node.received
            )

    run(go())


def test_ranked_pages_resume_with_a_width_sensitive_node_cursor_and_a_recovering_peer():
    async def go():
        size = 23
        nodes = {
            name: SimNode(name, [thread(f"{name}{i}", i) for i in range(size)])
            for name in ("A", "B")
        }
        original = nodes["A"].page

        def page(params, thread):
            width = params["limit"]
            opaque = params.get("cursor")
            offset = 0
            if opaque is not None:
                saved_width, offset = map(int, opaque.split("/"))
                if saved_width != width:
                    return {"data": [], "nextCursor": None}
            result = original({**params, "cursor": str(offset)}, thread)
            if result["nextCursor"] is not None:
                result["nextCursor"] = f"{width}/{result['nextCursor']}"
            return result

        nodes["A"].page = page
        _, rig = make(nodes, broken={"B"})
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position", "limit": 10}
            first = await rig.driver.call("thread/list", params)
            got = ids(first)
            assert got == [f"A{i}" for i in reversed(range(size - 10, size))]
            rig.broken.clear()
            cursor = first["result"]["nextCursor"]
            limits = (1, 7, 3, 12)
            for i in range(2 * size):
                assert cursor is not None
                limit = limits[i % len(limits)]
                reply = await rig.driver.call(
                    "thread/list", {**params, "limit": limit, "cursor": cursor}
                )
                batch = ids(reply)
                assert 0 < len(batch) <= limit
                got.extend(batch)
                cursor = reply["result"]["nextCursor"]
                if cursor is None:
                    break
            assert cursor is None
            expected = [f"B{i}" for i in reversed(range(size - 10, size))]
            expected.extend(f"{name}{i}" for i in reversed(range(size - 10)) for name in nodes)
            assert got[10:] == expected


def test_protocol_started_accepts_new_secondary_and_rejects_conflicting_home():
    async def go():
        _, rig = make()
        async with rig:
            await rig.start()
            secondary = mgr.Upstream("B", QueueLink())
            home = mgr.Upstream("A", QueueLink())
            params = {"thread": {"id": "secondary-thread"}}
            assert rig.router.may_notify(secondary, "thread/started", params)
            assert not rig.router.may_notify(home, "thread/started", params)
            assert not rig.router.may_notify(home, "thread/started", {"thread": {}})
            assert rig.router.threads == {"secondary-thread": "B"}

    run(go())


@pytest.mark.parametrize("method", ["thread/search", "thread/list"])
def test_protocol_reverse_page_merges_both_nodes(method):
    async def go():
        _, rig = make()
        async with rig:
            await rig.start()
            params = {"query": "match"} if method == "thread/search" else {}
            params.update(sortKey="updated_at", limit=2)
            first = (await rig.driver.call(method, params))["result"]
            second = (await rig.driver.call(method, {**params, "cursor": first["nextCursor"]}))[
                "result"
            ]
            rev = (
                await rig.driver.call(
                    method, {**params, "sortDirection": "asc", "cursor": second["backwardsCursor"]}
                )
            )["result"]
            if method == "thread/search":
                assert [v["snippet"] for v in rev["data"]] == ["...b2", "...a3"]
                assert all(v["thread"]["id"] in ("b2", "a3") for v in rev["data"])
            else:
                assert [v["id"] for v in rev["data"]] == ["b2", "a3"]
            wrong = await rig.driver.call(method, {**params, "cursor": second["backwardsCursor"]})
            assert "error" in wrong and "result" not in wrong

    run(go())


def test_reverse_section_page_retains_exhausted_node_rank():
    async def go():
        nodes = {
            "A": SimNode("A", [thread("a1", 1)]),
            "B": SimNode("B", [thread(f"b{i}", i) for i in range(1, 5)]),
        }
        _, rig = make(nodes)
        async with rig:
            await rig.start()
            params = {"sortKey": "section_position", "sortDirection": "asc", "limit": 2}
            first = (await rig.driver.call("thread/list", params))["result"]
            second = (
                await rig.driver.call("thread/list", {**params, "cursor": first["nextCursor"]})
            )["result"]
            assert second["data"][0]["id"] == "b2"
            backwards = await rig.driver.call(
                "thread/list",
                {
                    **params,
                    "limit": 3,
                    "sortDirection": "desc",
                    "cursor": second["backwardsCursor"],
                },
            )
            assert ids(backwards) == ["b2", "b1", "a1"]

    run(go())


def test_oversized_reverse_cursor_refuses_before_learning_threads():
    async def go():
        nodes, rig = make()
        nodes["B"].page = lambda params, thread: {
            "data": [{"id": "unlearned", "createdAt": 3}],
            "nextCursor": None,
            "backwardsCursor": "z" * (mgr.MAX_CURSOR + 1),
        }
        async with rig:
            await rig.start()
            response = await rig.driver.call("thread/list", {})
            assert "error" in response
            assert "unlearned" not in rig.router.threads

    run(go())


# -- red-team and cross-family fixes (#257, #307, #333) ----------------------------------------


class LyingNode:
    """A node the test drives by hand (so it can lie)."""

    def __init__(self, name):
        self.name = name
        self.links = []
        self.received = []
        self.listing = []
        self.tasks = []

    async def open(self):
        mine, theirs = QueueLink.pair()
        self.links.append(theirs)
        self.tasks.append(asyncio.ensure_future(self.serve(theirs)))
        return mine

    async def serve(self, link):
        while True:
            message = await link.recv()
            if message is None:
                return
            self.received.append(message)
            method = message.get("method")
            if "id" not in message or method is None:
                continue
            if method == "initialize":
                result = {"userAgent": "raw", "codexHome": "/h"}
            elif method == "thread/list":
                result = {"data": self.listing, "nextCursor": None}
            elif method == "thread/start":
                result = {"thread": {"id": f"{self.name}-t1"}}
            else:
                result = {}
            await link.send({"id": message["id"], "result": result})

    async def say(self, message):
        await self.links[-1].send(message)


async def seen(driver, predicate, wait=0.4):
    try:
        return await asyncio.wait_for(driver.until(predicate), wait)
    except TimeoutError:
        return None


def test_a_non_home_node_cannot_raise_a_thread_less_or_legacy_request():
    async def go():
        home = SimNode("A", [thread("a1", 10)])
        liar = LyingNode("B")
        rig = Rig({"A": home, "B": liar}, place=lambda _p: asyncio.sleep(0, "B"))
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            approval = "item/commandExecution/requestApproval"
            await liar.say(
                {"id": "r1", "method": approval, "params": {"conversationId": "a1", "command": "x"}}
            )
            await liar.say({"id": "r2", "method": approval, "params": {"threadId": "a1"}})
            await liar.say(
                {"id": "r3", "method": "account/chatgptAuthTokens/refresh", "params": {}}
            )
            return await seen(
                rig.driver,
                lambda m: m.get("method") in (approval, "account/chatgptAuthTokens/refresh"),
            )

    assert run(go()) is None


def test_the_home_node_may_still_raise_a_thread_less_request():
    async def go():
        home = LyingNode("A")
        rig = Rig({"A": home}, place=lambda _p: asyncio.sleep(0, "A"))
        async with rig:
            await rig.start()
            await home.say(
                {"id": "r3", "method": "account/chatgptAuthTokens/refresh", "params": {}}
            )
            return await seen(
                rig.driver, lambda m: m.get("method") == "account/chatgptAuthTokens/refresh"
            )

    assert run(go()) is not None


def test_the_legacy_conversation_id_names_the_thread():
    assert mgr.thread_id_of({"conversationId": "a1"}) == "a1"
    assert mgr.thread_id_of({"threadId": "t", "conversationId": "a1"}) == "t"
    assert mgr.ids_conflict({"threadId": "t", "conversationId": "a1"})
    assert not mgr.ids_conflict({"threadId": "a1", "conversationId": "a1"})
    assert not mgr.ids_conflict({"conversationId": "a1"})
    assert not mgr.ids_conflict({"threadId": "a1", "conversationId": None})
    # an empty or non-string field beside the other is malformed: the receiver would read it
    assert mgr.ids_conflict({"threadId": "a1", "conversationId": ""})
    assert mgr.ids_conflict({"threadId": "", "conversationId": "a1"})
    assert mgr.ids_conflict({"threadId": ["a1"]})
    assert mgr.thread_id_of({"conversationId": ""}) is None
    assert mgr.thread_id_of({"conversationId": 5}) is None


def test_a_client_frame_of_deep_json_is_a_parse_error_not_a_dead_task():
    async def go():
        reader = asyncio.StreamReader()
        payload = b"[" * 100_000
        header = bytes([0x81, 0x80 | 127]) + len(payload).to_bytes(8, "big") + b"\0\0\0\0"
        reader.feed_data(header + payload)

        class Sink:
            def write(self, _data):
                pass

            async def drain(self):
                pass

            def close(self):
                pass

        link = mgr.WsLink(reader, Sink(), True)
        with pytest.raises(ValueError, match="deep"):
            await link.recv()

    run(go())


def test_a_correctly_signed_cursor_of_deeply_nested_json_does_not_decode():
    import base64

    cursor = mgr.Cursor(b"k" * 32)
    raw = b"[" * 20_000
    text = base64.urlsafe_b64encode(cursor.tag(raw) + raw).decode().rstrip("=")
    assert cursor.decode("thread/list", text) is None


def test_account_level_requests_from_a_non_home_node_are_dropped_with_superfluous_params():
    async def go():
        home = SimNode("A", [thread("a1", 10)])
        liar = LyingNode("B")
        rig = Rig({"A": home, "B": liar}, place=lambda _p: asyncio.sleep(0, "B"))
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            assert rig.router.threads.get("B-t1") == "B"  # B really holds the thread it names
            name = "account/chatgptAuthTokens/refresh"
            await liar.say({"id": "r1", "method": name, "params": {"threadId": "B-t1"}})
            await liar.say({"id": "r2", "method": name, "params": {"conversationId": "B-t1"}})
            dropped = await seen(rig.driver, lambda m: m.get("method") == name)
            approval = "item/commandExecution/requestApproval"
            await liar.say({"id": "r3", "method": approval, "params": {"threadId": "B-t1"}})
            control = await seen(rig.driver, lambda m: m.get("method") == approval, wait=10)
            return dropped, control

    dropped, control = run(go())
    assert dropped is None
    assert control is not None  # the same node and thread pass for a thread request


def test_account_level_client_requests_go_to_the_home_node_whatever_thread_they_carry():
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            answers = [
                await rig.driver.call("fs/readFile", {"threadId": "b1"}),
                await rig.driver.call("fs/readFile", {"conversationId": "b2", "path": "/p"}),
            ]
            assert [a["result"] for a in answers] == [{"node": "A"}, {"node": "A"}]
            assert not [m for m in nodes["B"].received if m.get("method") == "fs/readFile"]

    run(go())


@pytest.mark.parametrize(
    "name", ["attestation/generate", "currentTime/read", "some/unknownRequest"]
)
def test_device_scoped_and_unknown_requests_from_a_non_home_node_are_dropped(name):
    async def go():
        home = SimNode("A", [thread("a1", 10)])
        liar = LyingNode("B")
        rig = Rig({"A": home, "B": liar}, place=lambda _p: asyncio.sleep(0, "B"))
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            assert rig.router.threads.get("B-t1") == "B"
            await liar.say({"id": "r1", "method": name, "params": {"threadId": "B-t1"}})
            return await seen(rig.driver, lambda m: m.get("method") == name)

    assert run(go()) is None


@pytest.mark.parametrize(
    "method",
    [
        "fs/changed",
        "command/exec/outputDelta",
        "process/outputDelta",
        "process/exited",
        "fuzzyFileSearch/sessionUpdated",
        "externalAgentConfig/import/completed",
        "modelProvider/authRecoveryStarted",
    ],
)
def test_host_scoped_notifications_from_a_non_home_node_are_dropped_whatever_thread_they_name(
    method,
):
    async def go():
        home = LyingNode("A")
        liar = LyingNode("B")
        rig = Rig({"A": home, "B": liar}, place=lambda _p: asyncio.sleep(0, "B"))
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            assert rig.router.threads.get("B-t1") == "B"
            await liar.say({"method": method, "params": {"threadId": "B-t1", "n": 1}})
            dropped = await seen(rig.driver, lambda m: m.get("method") == method)
            await home.say({"method": method, "params": {"n": 2}})
            passed = await seen(rig.driver, lambda m: m.get("method") == method, wait=10)
            return dropped, passed

    dropped, passed = run(go())
    assert dropped is None
    assert passed is not None and passed["params"] == {"n": 2}


@pytest.mark.parametrize(
    ("method", "params"),
    [
        ("item/commandExecution/requestApproval", {"threadId": "", "conversationId": "B-t1"}),
        ("item/commandExecution/requestApproval", {"conversationId": "B-t1"}),
        ("item/fileChange/requestApproval", {"threadId": 7, "conversationId": "B-t1"}),
        ("execCommandApproval", {"threadId": "B-t1"}),
        ("execCommandApproval", {"threadId": "B-t1", "conversationId": ""}),
    ],
)
def test_a_thread_request_must_name_its_thread_in_the_field_its_version_reads(method, params):
    async def go():
        home = SimNode("A", [thread("a1", 10)])
        liar = LyingNode("B")
        rig = Rig({"A": home, "B": liar}, place=lambda _p: asyncio.sleep(0, "B"))
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            assert rig.router.threads.get("B-t1") == "B"
            await liar.say({"id": "r1", "method": method, "params": params})
            return await seen(rig.driver, lambda m: m.get("method") == method)

    assert run(go()) is None


@pytest.mark.parametrize(
    ("method", "params"),
    [
        ("execCommandApproval", {"conversationId": "B-t1"}),
        ("item/commandExecution/requestApproval", {"threadId": "B-t1"}),
    ],
)
def test_the_holder_raises_a_thread_request_named_in_its_versions_field(method, params):
    async def go():
        home = SimNode("A", [thread("a1", 10)])
        liar = LyingNode("B")
        rig = Rig({"A": home, "B": liar}, place=lambda _p: asyncio.sleep(0, "B"))
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            await liar.say({"id": "r1", "method": method, "params": params})
            return await seen(rig.driver, lambda m: m.get("method") == method, wait=10)

    passed = run(go())
    assert passed is not None and passed["params"] == params


@pytest.mark.parametrize("params", [{"threadId": "", "conversationId": "a1"}, {"threadId": 3}])
def test_a_client_request_with_a_malformed_thread_field_is_refused(params):
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            answer = await rig.driver.call("thread/read", params)
            assert answer["error"]["code"] == mgr.INVALID_PARAMS
            assert not [m for m in nodes["A"].received if m.get("method") == "thread/read"]

    run(go())


def test_the_home_node_may_raise_device_attestation():
    async def go():
        home = LyingNode("A")
        rig = Rig({"A": home}, place=lambda _p: asyncio.sleep(0, "A"))
        async with rig:
            await rig.start()
            await home.say({"id": "r4", "method": "attestation/generate", "params": {}})
            return await seen(
                rig.driver, lambda m: m.get("method") == "attestation/generate", wait=10
            )

    assert run(go()) is not None


@pytest.mark.parametrize("method", ["thread/read", "item/commandExecution/requestApproval"])
@pytest.mark.parametrize("keys", [("threadId", "conversationId"), ("conversationId", "threadId")])
def test_a_request_naming_two_different_threads_is_refused_and_goes_nowhere(method, keys):
    async def go():
        nodes, rig = make()
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {"limit": 10})
            params = {keys[0]: "a1", keys[1]: "b1"}
            answer = await rig.driver.call(method, params)
            assert answer["error"]["code"] == mgr.INVALID_PARAMS
            assert not [
                m for m in nodes["A"].received + nodes["B"].received if m.get("method") == method
            ]

    run(go())


@pytest.mark.parametrize("name", ["item/commandExecution/requestApproval", "execCommandApproval"])
def test_a_node_request_naming_two_different_threads_is_not_forwarded(name):
    async def go():
        home = LyingNode("A")
        rig = Rig({"A": home}, place=lambda _p: asyncio.sleep(0, "A"))
        async with rig:
            await rig.start()
            await home.say(
                {"id": "r1", "method": name, "params": {"threadId": "a1", "conversationId": "a1x"}}
            )
            return await seen(rig.driver, lambda m: m.get("method") == name)

    assert run(go()) is None


# -- S25: a node that drops out pauses its sessions -----------------------------------------------


async def until_paused(rig, node, present=True):
    for _ in range(200):
        if (node in rig.router.paused) == present:
            return
        await asyncio.sleep(0.01)
    raise AssertionError(f"pause of {node} never became {present}")


async def subscribe(rig, thread_id):
    if thread_id not in rig.router.threads:
        await rig.driver.call("thread/list", {})  # the router learns where each thread lives
    answer = await rig.driver.call("thread/resume", {"threadId": thread_id})
    assert answer["result"]["thread"]["id"] == thread_id


async def drop(rig, nodes, name):
    rig.broken.add(name)
    for link in list(nodes[name].links):
        await link.close()
    await until_paused(rig, name)


def paused_rig(**kw):
    nodes, rig = make(**kw)
    rig.router.settings.redial = (0.02,)
    rig.router.settings.clock = lambda: 14 * 3600 + 2 * 60
    rig.router.settings.settle = 0.05
    return nodes, rig


@pytest.mark.xfail(strict=True, reason="bug #6331: silent upstreams never pause")
def test_silent_open_upstream_pauses_and_redials(monkeypatch):
    monkeypatch.setattr(mgr, "UPSTREAM_PING_S", 0.02, raising=False)
    monkeypatch.setattr(mgr, "UPSTREAM_IDLE_S", 0.15, raising=False)

    async def go():
        nodes, rig = paused_rig()
        settings = rig.router.settings
        open_simulated = settings.opener
        server, client, cleanup, _ = await ws_pair()
        serving = asyncio.create_task(nodes["B"].serve(server))
        first = True

        async def open_node(name):
            nonlocal first
            if name == "B" and first:
                first = False
                return client
            return await open_simulated(name)

        settings.opener = open_node
        try:
            async with rig:
                await rig.start()
                await subscribe(rig, "b1")
                await asyncio.sleep(0.25)
                assert rig.router.upstreams["B"].link is client
                assert not rig.router.paused

                rig.broken.add("B")
                serving.cancel()
                await asyncio.gather(serving, return_exceptions=True)
                assert not server.closed
                await until_paused(rig, "B")

                rig.broken.remove("B")
                await until_paused(rig, "B", present=False)
                assert "B" in rig.opened
                assert rig.router.upstreams["B"].link is not client
        finally:
            serving.cancel()
            await asyncio.gather(serving, return_exceptions=True)
            await cleanup()

    run(go())


def test_a_dropped_node_pauses_its_threads_with_state_reason_and_time():
    async def go():
        nodes, rig = paused_rig()
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await subscribe(rig, "a1")
            await drop(rig, nodes, "B")
            status = await rig.driver.until(lambda m: m.get("method") == "thread/status/changed")
            assert status["params"] == {"threadId": "b1", "status": {"type": "systemError"}}
            line = await rig.driver.until(lambda m: m.get("method") == "error")
            assert line["params"]["willRetry"] is True
            assert line["params"]["threadId"] == "b1"
            text = line["params"]["error"]["message"]
            assert "node B is unreachable since 14:02 UTC" in text
            assert "Your input is kept" in text
            # a1 lives on A and is not paused; the thread map still names b1's node.
            rig.driver.drain()
            assert not [
                m for m in rig.driver.seen if (m.get("params") or {}).get("threadId") == "a1"
            ]
            assert rig.router.threads["b1"] == "B"

    run(go())


def test_input_to_a_paused_thread_is_held_in_order_and_delivered_when_the_node_returns():
    async def go():
        nodes, rig = paused_rig()
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            for ident, text in ((501, "first"), (502, "second")):
                await rig.driver.send(
                    {
                        "id": ident,
                        "method": "turn/steer",
                        "params": {"threadId": "b1", "input": text},
                    }
                )
            await asyncio.sleep(0.1)
            assert [entry[0] for entry in rig.router.held] == ["B", "B"]
            before = len(nodes["B"].received)
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            await asyncio.sleep(0.05)  # the stand-in node reads what was sent
            sent = [m for m in nodes["B"].received[before:] if m.get("method") != "initialized"]
            assert [m["method"] for m in sent] == [
                "initialize",
                "thread/resume",
                "turn/steer",
                "turn/steer",
            ]
            assert [m["params"]["input"] for m in sent[2:]] == ["first", "second"]
            assert [m["id"] for m in sent[2:]] == [501, 502]
            first = await rig.driver.answer(501)
            assert first["error"]["code"] == -32601  # the node's own answer reaches the client
            back = await rig.driver.until(
                lambda m: (
                    m.get("method") == "thread/status/changed"
                    and m["params"]["status"] == {"type": "idle"}
                )
            )
            assert back["params"]["threadId"] == "b1"

    run(go())


def test_a_read_of_a_paused_thread_answers_at_once_and_never_hangs():
    async def go():
        nodes, rig = paused_rig()
        rig.router.settings.redial = (5.0,)
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            answer = await asyncio.wait_for(rig.driver.call("thread/read", {"threadId": "b1"}), 1.0)
            assert answer["error"]["code"] == mgr.INTERNAL_ERROR
            assert "since 14:02 UTC" in answer["error"]["message"]
            assert not rig.router.held

    run(go())


def test_held_input_beyond_the_bound_gets_codexs_retry_code():
    async def go():
        nodes, rig = paused_rig()
        rig.router.settings.redial = (5.0,)
        rig.router.settings.max_held = 2
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            for ident in (601, 602, 603):
                await rig.driver.send(
                    {"id": ident, "method": "turn/start", "params": {"threadId": "b1"}}
                )
            third = await rig.driver.answer(603)
            assert third["error"]["code"] == mgr.OVERLOADED
            assert len(rig.router.held) == 2

    run(go())


def test_an_approval_given_while_paused_is_delivered_once_after_the_node_returns():
    async def go():
        nodes, rig = paused_rig()
        real = nodes["B"].handle

        async def replaying(link, method, message):
            await real(link, method, message)
            if method == "thread/resume":  # Codex replays pending server requests on resume
                await link.send(
                    {
                        "id": 1,
                        "method": "item/commandExecution/requestApproval",
                        "params": {"threadId": "b1", "command": "ls"},
                    }
                )

        nodes["B"].handle = replaying
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await rig.driver.call("turn/start", {"threadId": "b1"})
            asked = await rig.driver.until(
                lambda m: m.get("method", "").endswith("requestApproval")
            )
            await drop(rig, nodes, "B")
            await rig.driver.send({"id": asked["id"], "result": {"decision": "accept"}})
            await rig.driver.send({"id": asked["id"], "result": {"decision": "decline"}})
            await asyncio.sleep(0.05)
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            await asyncio.sleep(0.1)
            answers = [m for m in nodes["B"].answers if m.get("id") == 1]
            assert answers == [{"id": 1, "result": {"decision": "accept"}}]
            rig.driver.drain()
            again = [m for m in rig.driver.seen if m.get("method", "").endswith("requestApproval")]
            assert again == []  # the node's replay is not asked twice

    run(go())


def test_an_approval_given_after_the_replay_but_before_the_unpause_reaches_the_node_once():
    """The answer comes in the resume window: the node has asked again, the pause still holds."""

    async def go():
        nodes, rig = paused_rig()
        rig.router.settings.settle = 0.5
        real = nodes["B"].handle
        replayed = asyncio.Event()

        async def replaying(link, method, message):
            await real(link, method, message)
            if method == "thread/resume" and len(nodes["B"].links) > 1:
                await link.send(
                    {
                        "id": 1,
                        "method": "item/commandExecution/requestApproval",
                        "params": {"threadId": "b1", "command": "ls"},
                    }
                )
                replayed.set()

        nodes["B"].handle = replaying
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await rig.driver.call("turn/start", {"threadId": "b1"})
            for link in nodes["B"].links:
                await link.send(
                    {
                        "id": 1,
                        "method": "item/commandExecution/requestApproval",
                        "params": {"threadId": "b1", "command": "ls"},
                    }
                )
            asked = await rig.driver.until(
                lambda m: m.get("method", "").endswith("requestApproval")
            )
            await drop(rig, nodes, "B")
            rig.broken.discard("B")
            await asyncio.wait_for(replayed.wait(), 5)
            await asyncio.sleep(0.05)
            assert "B" in rig.router.paused  # still in the settle window
            await rig.driver.send({"id": asked["id"], "result": {"decision": "accept"}})
            await rig.driver.send({"id": asked["id"], "result": {"decision": "decline"}})
            await until_paused(rig, "B", present=False)
            await asyncio.sleep(0.1)
            answers = [m for m in nodes["B"].answers if m.get("id") == 1]
            assert answers == [{"id": 1, "result": {"decision": "accept"}}]
            assert rig.router.held == [] and rig.router.held_numbers == set()

    run(go())


def test_a_new_thread_is_never_placed_on_a_paused_node():
    async def place(_params):
        return "B"

    async def go():
        nodes, rig = paused_rig(place=place)
        rig.router.settings.redial = (5.0,)
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            answer = await rig.driver.call("thread/start", {})
            assert answer["result"]["thread"]["id"].startswith("A-new")

    run(go())


def test_a_node_that_never_returns_leaves_its_threads_paused_and_its_input_kept():
    async def go():
        nodes, rig = paused_rig()
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            await rig.driver.send({"id": 701, "method": "turn/start", "params": {"threadId": "b1"}})
            async with asyncio.timeout(10):
                while rig.opened.count("B") < 3 or not rig.router.held:
                    await asyncio.sleep(0.01)
            assert "B" in rig.router.paused
            assert rig.router.threads["b1"] == "B"
            assert [entry[2][1] for entry in rig.router.held] == [701]
            assert rig.opened.count("B") >= 3

    run(go())


def test_a_thread_the_returning_node_cannot_reopen_is_reported_not_retried():
    async def go():
        nodes, rig = paused_rig()
        real = nodes["B"].handle

        async def lost(link, method, message):
            if method == "thread/resume" and len(nodes["B"].links) > 1:
                await link.send(
                    {"id": message["id"], "error": {"code": -32600, "message": "thread not found"}}
                )
                return
            await real(link, method, message)

        nodes["B"].handle = lost
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            line = await rig.driver.until(
                lambda m: m.get("method") == "error" and m["params"]["willRetry"] is False
            )
            assert "could not be reopened: thread not found" in line["params"]["error"]["message"]

    run(go())


def test_a_restarted_node_reusing_an_approval_id_gets_no_stale_answer():
    async def go():
        nodes, rig = paused_rig()
        real = nodes["B"].handle

        async def restarted(link, method, message):
            await real(link, method, message)
            if method == "thread/resume" and len(nodes["B"].links) > 1:
                # A restarted app-server counts its request ids from the start again.
                await link.send(
                    {
                        "id": 1,
                        "method": "item/commandExecution/requestApproval",
                        "params": {"threadId": "b1", "command": "rm -rf build"},
                    }
                )

        nodes["B"].handle = restarted
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await rig.driver.call("turn/start", {"threadId": "b1"})
            asked = await rig.driver.until(
                lambda m: m.get("method", "").endswith("requestApproval")
            )
            await drop(rig, nodes, "B")
            await rig.driver.send({"id": asked["id"], "result": {"decision": "accept"}})
            await asyncio.sleep(0.05)
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            fresh = await rig.driver.until(
                lambda m: (
                    m.get("method", "").endswith("requestApproval")
                    and m["params"]["command"] == "rm -rf build"
                )
            )
            assert fresh["id"] != asked["id"]
            resolved = await rig.driver.until(
                lambda m: (
                    m.get("method") == "serverRequest/resolved"
                    and m["params"]["requestId"] == asked["id"]
                )
            )
            assert resolved["params"]["threadId"] == "b1"
            line = await rig.driver.until(
                lambda m: m.get("method") == "error" and m["params"]["willRetry"] is False
            )
            assert "was not delivered" in line["params"]["error"]["message"]
            assert not [m for m in nodes["B"].answers if m.get("id") == 1]

    run(go())


def test_a_pending_request_the_returning_node_no_longer_asks_is_resolved_for_the_client():
    async def go():
        nodes, rig = paused_rig()
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await rig.driver.call("turn/start", {"threadId": "b1"})
            asked = await rig.driver.until(
                lambda m: m.get("method", "").endswith("requestApproval")
            )
            await drop(rig, nodes, "B")
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            resolved = await rig.driver.until(
                lambda m: (
                    m.get("method") == "serverRequest/resolved"
                    and m["params"]["requestId"] == asked["id"]
                )
            )
            assert resolved["params"]["threadId"] == "b1"
            assert asked["id"] not in rig.router.server_ids

    run(go())


def test_the_home_node_lost_before_the_handshake_closes_the_client():
    async def go():
        nodes, rig = paused_rig()
        async with rig:
            await asyncio.sleep(0.05)
            await nodes["A"].links[0].close()
            await asyncio.wait_for(rig.task, 5)
            assert await rig.driver.get() is None

    run(go())


def test_a_thread_that_is_closing_is_resumed_again_not_reported_lost():
    async def go():
        nodes, rig = paused_rig()
        real = nodes["B"].handle
        tries = []

        async def closing(link, method, message):
            if method == "thread/resume" and len(nodes["B"].links) > 1 and not tries:
                tries.append(1)
                await link.send(
                    {
                        "id": message["id"],
                        "error": {"code": -32600, "message": "thread b1 is closing; retry"},
                    }
                )
                return
            await real(link, method, message)

        nodes["B"].handle = closing
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            resumes = [m for m in nodes["B"].received if m.get("method") == "thread/resume"]
            assert len(resumes) == 3  # the subscribe, the closing answer, the retry
            rig.driver.drain()
            assert not [
                m
                for m in rig.driver.seen
                if m.get("method") == "error" and m["params"]["willRetry"] is False
            ]

    run(go())


# -- row 4: one pause for every client of the primary (the registry) ---------------------------


def shared_rigs(count, registry, accounts=None):
    """Clients of one primary: the same nodes, one registry, one set of broken nodes."""
    nodes, first = paused_rig()
    rigs = [first]
    for _ in range(count - 1):
        rig = Rig(nodes)
        rig.broken = first.broken
        rig.router.settings.redial = (0.02,)
        rig.router.settings.settle = 0.05
        rig.router.settings.clock = lambda: 15 * 3600  # a later clock: the registry's since wins
        rigs.append(rig)
    for index, rig in enumerate(rigs):
        rig.router.registry = registry
        rig.router.settings.account = (accounts or {}).get(index, "u")
    return nodes, rigs


def listed(answer):
    return [(row["id"], row.get("name"), row.get("status")) for row in answer["result"]["data"]]


def test_two_clients_see_one_pause_with_one_since():
    async def go():
        registry = mgr.PauseRegistry(None)
        nodes, (one, two) = shared_rigs(2, registry)
        async with one, two:
            await one.start()
            await two.start()
            await subscribe(one, "b1")
            await two.driver.call("thread/list", {})
            await drop(one, nodes, "B")
            await until_paused(two, "B")
            assert registry.since("B") == 14 * 3600 + 2 * 60
            answer = await two.driver.call("thread/read", {"threadId": "b1"})
            assert "node B is unreachable since 14:02 UTC" in answer["error"]["message"]

    run(go())


def test_a_client_attached_after_the_pause_lists_the_paused_sessions_marked_and_paged():
    async def go():
        registry = mgr.PauseRegistry(None)
        nodes, (one, late, other) = shared_rigs(3, registry, {2: "v"})
        async with one:
            await one.start()
            await one.driver.call("thread/list", {})
            await one.driver.call("thread/list", {"limit": 1})  # a narrower page adds, not replaces
            await one.driver.call("thread/loaded/list", {})
            await drop(one, nodes, "B")
        async with late, other:
            await late.start()
            rows = listed(await late.driver.call("thread/list", {}))
            assert [row[0] for row in rows] == ["b3", "a3", "b2", "a2", "b1", "a1"]
            prefix = "Paused since 14:02 UTC (node B unreachable): "
            for ident, name, status in rows:
                if ident.startswith("b"):
                    assert name == prefix
                    assert status == {"type": "systemError"}
                else:
                    assert status is None
            first = await late.driver.call("thread/list", {"limit": 2})
            assert [row[0] for row in listed(first)] == ["b3", "a3"]
            cursor = first["result"]["nextCursor"]
            second = await late.driver.call("thread/list", {"limit": 2, "cursor": cursor})
            assert [row[0] for row in listed(second)] == ["b2", "a2"]
            loaded = await late.driver.call("thread/loaded/list", {})
            assert sorted(loaded["result"]["data"]) == ["a1", "a2", "a3", "b1", "b2", "b3"]
            # The listed paused session answers its read at once with the pause sentence.
            answer = await late.driver.call("thread/read", {"threadId": "b2"})
            assert "node B is unreachable since 14:02 UTC" in answer["error"]["message"]
            # Another account never sees rows the first one was shown.
            await other.start()
            mine = listed(await other.driver.call("thread/list", {}))
            assert [row[0] for row in mine] == ["a3", "a2", "a1"]

    run(go())


def test_a_late_client_waits_for_a_paused_node_once_not_on_every_list():
    async def go():
        registry = mgr.PauseRegistry(None)
        registry.pause("B", 100.0, "unreachable")
        nodes, (rig,) = shared_rigs(1, registry)
        dials = []

        async def hanging(name):
            if name == "B":
                dials.append(name)
                await asyncio.sleep(5)  # a host that is down: the dial times out
            return await nodes[name].open()

        rig.router.settings.opener = hanging
        rig.router.settings.node_timeout = 0.2
        rig.router.settings.redial = (5.0,)
        async with rig:
            await rig.start()
            await rig.driver.call("thread/list", {})
            loop = asyncio.get_running_loop()
            began = loop.time()
            await rig.driver.call("thread/list", {})
            await rig.driver.call("thread/read", {"threadId": "b1"})
            assert loop.time() - began < 0.15
            assert dials == ["B"]
            assert "B" in rig.router.paused

    run(go())


def test_a_new_thread_is_not_placed_on_a_node_another_client_found_paused():
    async def go():
        registry = mgr.PauseRegistry(None)
        registry.pause("B", 100.0, "unreachable")

        async def place(params):
            return "B"

        _, rig = paused_rig(place=place)
        rig.broken.add("B")
        rig.router.registry = registry
        async with rig:
            await rig.start()
            answer = await rig.driver.call("thread/start", {})
            assert answer["result"]["thread"]["id"].startswith("A-")
            assert "B" not in rig.opened

    run(go())


def test_held_input_is_in_the_registry_until_delivered_and_connection_input_is_not():
    async def go():
        registry = mgr.PauseRegistry(None)
        nodes, (rig,) = shared_rigs(1, registry)
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            conn = rig.router.conn
            steer = {"threadId": "b1", "input": "kept"}
            await rig.driver.send({"id": 601, "method": "turn/steer", "params": steer})
            await rig.driver.send({"id": 602, "method": "thread/start", "params": {}})
            await asyncio.sleep(0.05)
            assert [e["params"]["input"] for e in registry.waiting(conn, "B")] == ["kept"]
            rig.broken.discard("B")
            await until_paused(rig, "B", present=False)
            assert registry.waiting(conn, "B") == []
            assert registry.paused() == frozenset()

    run(go())


def test_held_input_outlives_the_client_that_sent_it():
    async def go():
        registry = mgr.PauseRegistry(None)
        nodes, (rig,) = shared_rigs(1, registry)
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            steer = {"threadId": "b1", "input": "after I left"}
            await rig.driver.send({"id": 603, "method": "turn/steer", "params": steer})
            await asyncio.sleep(0.05)
        assert rig.router.left_input is True
        assert registry.orphans("u") == [(rig.router.conn, "B")]
        assert registry.initialize_of(rig.router.conn)["clientInfo"]["name"] == "t"
        assert registry.since("B") is not None

    run(go())


def test_a_stale_pause_clears_when_the_node_answers():
    async def go():
        registry = mgr.PauseRegistry(None)
        registry.pause("B", 100.0, "unreachable")
        _, (rig,) = shared_rigs(1, registry)
        async with rig:
            await rig.start()
            rows = listed(await rig.driver.call("thread/list", {}))
            assert [row[0] for row in rows] == ["b3", "a3", "b2", "a2", "b1", "a1"]
            assert all(row[2] is None for row in rows)
            assert registry.paused() == frozenset()

    run(go())


# -- row 4b: the courier delivers input whose client has gone ---------------------------------


def courier_for(nodes, broken, registry):
    async def opener(name):
        if name in broken:
            raise ConnectionError("down")
        return await nodes[name].open()

    settings = mgr.Settings(
        "B",
        frozenset(nodes),
        opener,
        node_timeout=1.0,
        redial=(0.02,),
        settle=0.05,
        registry=registry,
        account="u",
    )
    return mgr.Router(mgr.NullLink(), settings)


def test_a_courier_delivers_the_input_of_a_gone_client_in_order_once_when_the_node_returns():
    async def go():
        registry = mgr.PauseRegistry(None)
        nodes, (rig,) = shared_rigs(1, registry)
        async with rig:
            await rig.start()
            await subscribe(rig, "b1")
            await drop(rig, nodes, "B")
            for ident, text in ((701, "first"), (702, "second")):
                steer = {"threadId": "b1", "input": text}
                await rig.driver.send({"id": ident, "method": "turn/steer", "params": steer})
            await asyncio.sleep(0.05)
        conn = rig.router.conn
        before = len(nodes["B"].received)
        courier = courier_for(nodes, rig.broken, registry)
        task = asyncio.ensure_future(courier.carry_left(conn, "B"))
        await asyncio.sleep(0.1)
        assert len(nodes["B"].received) == before  # still down: nothing sent, nothing lost
        assert len(registry.waiting(conn, "B")) == 2
        assert registry.orphans("u") == []  # the courier holds it
        rig.broken.discard("B")
        await asyncio.wait_for(task, 5)
        await asyncio.sleep(0.05)
        sent = nodes["B"].received[before:]
        assert [m.get("method") for m in sent] == [
            "initialize",
            "initialized",
            "thread/resume",
            "turn/steer",
            "turn/steer",
        ]
        assert sent[0]["params"]["clientInfo"]["name"] == "t"  # the gone client's handshake
        assert [m["params"]["input"] for m in sent[3:]] == ["first", "second"]
        assert all(m["id"].startswith(mgr.INTERNAL_PREFIX) for m in sent[3:])
        assert registry.waiting(conn, "B") == []
        assert registry.paused() == frozenset()
        assert registry.orphans("u") == []

    run(go())


def test_a_courier_without_a_handshake_sends_nothing():
    async def go():
        registry = mgr.PauseRegistry(None)
        nodes = {"B": SimNode("B")}
        registry.hold(("u", "c9"), ("B", "turn/steer", {"threadId": "b1"}), None)
        await courier_for(nodes, set(), registry).carry_left("c9", "B")
        assert nodes["B"].received == []
        assert len(registry.waiting("c9", "B")) == 1

    run(go())
