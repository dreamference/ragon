"""The primary's door: policy, session table, checks and forwarding together (FRONTDOOR §2.4, §2.6).

The nodes are stand-ins behind the product's own node port with real certificates. Each answers the
primary's question for its load and any model request. The primary's own engine is a plain server.
"""

import asyncio
import contextlib
import dataclasses
import functools
import json
import time

import pytest

from dreamference.node.group_endpoint import front_door, node_state, node_states, own_model
from dreamference.node.group_endpoint.door_nodes import NODES_FILE, SERVED_FILE
from dreamference.node.group_endpoint.door_request import DoorRequest
from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.front_door import FrontDoor
from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_limits import PlacementLimits
from dreamference.node.group_endpoint.placement_request import BACKGROUND, INTERACTIVE
from dreamference.node.group_endpoint.pool_state import PoolState
from dreamference.node.group_endpoint.session_key import named_session_key
from tests.test_cluster_certificates import (  # noqa: F401 - three of them are fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_group_endpoint_forward import (  # noqa: F401 - one of them is a fixture
    CREATED,
    FIRST,
    LAST,
    SSE,
    Browser,
    StandIn,
    chunk,
    links,
    run,
    soon,
)

ANSWER = CREATED + FIRST + LAST
PRIMARY = "primary"
CAP = 2


def report(cap=CAP, longest=1000, state="ok"):
    load = {"sessions_busy": 0, "queue": 0, "sessions_total": cap, "max_context": longest}
    known = {"state": state, "hold": None, "node_id": "n", "version": "1", "build": "b"}
    return {**known, **load, "marks_every_s": None, "histories": None}


class Node(StandIn):
    """A node, or with `local` the primary's own engine, that counts what runs on it."""

    def __init__(self, folder, node_id, **said):
        super().__init__(folder, node_id, self.reply)
        self.said = said
        self.hold = asyncio.Event()
        self.hold.set()
        self.status = 200
        self.running = 0
        self.checks = 0
        self.tells = asyncio.Event()
        self.tells.set()

    async def local(self):
        self.server = await asyncio.start_server(self._serve, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]
        return self

    async def reply(self, _node, reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        if head.startswith(b"GET /ragon/v1/load "):
            self.checks += 1
            await self.tells.wait()
            body = json.dumps(report(**self.said)).encode()
            writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n%b" % (len(body), body))
            await writer.drain()
            return
        length = int(head.lower().split(b"content-length: ")[1].split(b"\r\n")[0])
        self.requests.append(json.loads(await reader.readexactly(length)))
        self.running += 1
        left = asyncio.ensure_future(reader.read())
        held = asyncio.ensure_future(self.hold.wait())
        try:
            await asyncio.wait({left, held}, return_when=asyncio.FIRST_COMPLETED)
            if self.status != 200:
                line = (
                    f"HTTP/1.1 {self.status} No\r\nRetry-After: 9\r\nContent-Length: 4\r\n\r\nfull"
                )
                writer.write(line.encode())
            elif held.done():
                pieces = b"".join(chunk(piece) for piece in (CREATED, FIRST, LAST))
                writer.write(SSE + pieces + b"0\r\n\r\n")
            await writer.drain()
        finally:
            self.running -= 1
            left.cancel()
            held.cancel()


class Cluster:
    """Two nodes, the first `listed` of them in the list, and a primary whose door is open."""

    def __init__(self, links, folder, listed=2, **own):  # noqa: F811
        self.links, self.folder, self.listed = links, folder, listed
        (folder / "runtime").mkdir()  # `ModelGate.start` makes it
        self.a, self.b = Node(links / NODE, NODE), Node(links / OTHER, OTHER)
        self.own = Node(links, PRIMARY, **own)
        self.own_up = True
        self.door = None
        self.saved = {"nodes": {}}
        self.held = ""

    async def __aenter__(self):
        await self.a.__aenter__()
        await self.b.__aenter__()
        await self.own.local()
        self.write(*(self.a, self.b)[: self.listed])
        await self.open()
        return self

    async def __aexit__(self, *_):
        self.door.close()
        for node in (self.a, self.b, self.own):
            node.hold.set()
            node.server.close()

    def write(self, *listed, tested=True, speeds=()):
        served = {"version": "1", "build": "b"}
        (self.folder / SERVED_FILE).write_text(json.dumps(served), encoding="utf-8")
        passed = {"tested": tested, **served, "primary": "b"}
        rows = {n.node_id: {"host": "127.0.0.1", "port": n.port, **passed} for n in listed}
        for node_id, speed in dict(speeds).items():
            rows[node_id]["speed"] = speed
        text = json.dumps({"version": 1, "nodes": rows})
        (self.folder / NODES_FILE).write_text(text, encoding="utf-8")

    def follow(self, *listed):
        """The host changed the list and the time to read it again has come."""
        self.write(*listed)
        self.door._read()

    async def open(self):
        """The gate starts: it knows the list of the nodes and nothing else."""

        def own():
            return ForwardNode(PRIMARY, "127.0.0.1", self.own.port, None, local=True)

        async def ask(_seen):
            if not self.own_up:
                raise OSError("the engine is down")
            return report(**self.own.said)

        def settings():
            return self.saved

        def held():
            return self.held

        if self.door is not None:
            self.door.close()
        self.door = FrontDoor(own, self.folder, self.links / PRIMARY, settings, ask, held)
        self.door.follow()

    async def ready(self, *names):
        """Waits until exactly these are in the pool."""
        while set(self.door._placement._pool) != set(names):
            await asyncio.sleep(0.01)

    def ask(self, browser, session=None, user="u", text="hi", group=None, klass=INTERACTIVE):
        """One request; a task that ends with its `ForwardResult`."""
        headers = [(b"thread-id", session.encode())] if session else []
        headers += [(b"session-id", group.encode())] if group else []
        body = json.dumps({"input": text, "stream": True}).encode()
        asked = DoorRequest.build("/v1/responses", headers, body, user, None)
        asked = dataclasses.replace(asked, klass=klass)
        gone = asyncio.ensure_future(browser.gone())
        client = ForwardClient(browser.gate_writer)
        return asyncio.ensure_future(self.door.run(asked, client, gone))

    async def where(self, session=None, **fields):
        """Runs one request to its end; the node that answered it."""
        async with Browser() as browser:
            work = self.ask(browser, session, **fields)
            assert (await browser.head())[0] == 200
            assert await browser.body() == ANSWER
            result = await work
            assert (result.outcome, result.failures) == ("finished", [])
            return result.node_id

    @contextlib.asynccontextmanager
    async def running(self, node, session=None, **fields):
        """A request that runs on `node` until the block ends."""
        node.hold.clear()
        async with Browser() as browser:
            before = node.running
            work = self.ask(browser, session, **fields)
            while node.running == before:
                await asyncio.sleep(0.01)
                assert not work.done()
            yield browser
            browser.writer.transport.abort()
            await soon(asyncio.wait({work}))


@pytest.fixture
def cluster(links, tmp_path):  # noqa: F811
    return functools.partial(Cluster, links, tmp_path)


def error_of(body):
    return json.loads(body)["error"]["code"]


def test_a_session_stays_a_new_one_goes_to_the_least_loaded_and_the_primary_is_last(cluster):
    async def scenario():
        async with cluster() as made:
            home = await made.where("s1")
            assert home != PRIMARY
            first, second = (made.a, made.b) if home == NODE else (made.b, made.a)
            await soon(made.ready(NODE, OTHER, PRIMARY))
            async with made.running(first, "s1"):
                assert await made.where("s2") == second.node_id
            first.hold.set()
            async with made.running(first, "s1"), made.running(first, "s1"):
                assert await made.where("s3") == second.node_id
                async with made.running(second, "s4"), made.running(second, "s5"):
                    assert await made.where("s6") == PRIMARY
            first.hold.set()
            second.hold.set()
            assert await made.where("s1") == home
            assert await made.where("s6") == PRIMARY, "its history is there"

            await made.open()  # the gate starts again
            assert len(made.door._placement._table) == 0
            assert await made.where("s6") != PRIMARY, "nothing is known of before"
            assert await made.where("s1") in (NODE, OTHER)
            assert len(made.door._placement._table) == 2

    run(scenario())


def test_the_faster_of_two_free_nodes_gets_a_new_session(cluster):
    """The door weights a node's load with the speed its self-test left in the list."""

    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            for fast, slow in ((made.a, made.b), (made.b, made.a)):
                made.write(made.a, made.b, speeds={fast.node_id: 50.0, slow.node_id: 20.0})
                made.door._read()
                went = [await made.where(f"{fast.node_id}-{n}") for n in range(3)]
                assert went == [fast.node_id] * 3

    run(scenario())


def test_a_session_from_before_the_first_node_stays_with_its_history(cluster):
    async def scenario():
        async with cluster(listed=0) as made:
            assert not made.door.active
            made.write(made.a, tested=False)
            made.door.follow()
            assert made.door.active
            await soon(made.ready(PRIMARY))
            assert await made.where("s1") == PRIMARY
            made.follow(made.a)
            await soon(made.ready(NODE, PRIMARY))
            assert await made.where("s1") == PRIMARY
            assert await made.where("s2") == NODE

    run(scenario())


def test_a_request_that_fits_no_node_is_refused_before_it_waits(cluster):
    async def scenario():
        async with cluster(longest=500) as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            async with Browser() as browser:
                work = made.ask(browser, text="x " * 1000 * 17)
                status, _ = await browser.head()
                body = await browser.body()
                assert (status, error_of(body)) == (400, "context_length_exceeded")
                assert b"1000 tokens" in body
                assert ((await work).outcome, made.door._placement.sent) == ("refused", 0)
            # Perhaps too long: the engine with the most room decides.
            made.a.said["longest"] = made.b.said["longest"] = 400
            for node in (NODE, OTHER):
                made.door._states.node(node).wake.set()
            while made.door._placement.largest() != 500:
                await asyncio.sleep(0.01)
            assert await made.where(text="word " * 500) == PRIMARY

    run(scenario())


def test_a_request_moves_to_another_node_and_the_dead_one_gets_no_more(cluster):
    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            home = await made.where("s1")
            dead, alive = (made.a, made.b) if home == NODE else (made.b, made.a)
            dead.server.close()
            async with Browser() as browser:
                work = made.ask(browser, "s1")
                assert (await browser.head())[0] == 200
                assert await browser.body() == ANSWER
                result = await work
            assert result.failures == [(home, "unreachable")]
            assert result.node_id == alive.node_id
            assert home not in made.door._placement._pool
            assert await made.where("s1") == alive.node_id, "the session moved with it"
            assert made.door._placement._running == {}
            assert made.door._turns == {}

    run(scenario())


def test_the_only_node_says_itself_that_it_is_full_and_at_once(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            await soon(made.ready(NODE))
            made.a.status = 503
            async with Browser() as browser:
                work = made.ask(browser)
                status, head = await browser.head()
                assert (status, await browser.body()) == (503, b"full")
                assert "retry-after: 9" in head
                assert (await work).failures == [(NODE, "node-error")]
            assert NODE in made.door._placement._pool, "it answered, so it is not down"

    run(scenario())


def test_a_failure_right_after_a_restart_waits_for_the_first_checks(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            made.a.server.close()
            made.door._placement.node_ready(NODE, seats=1, max_length=1000)  # a check just before
            made.door._states.node(NODE).report = NodeReport.parse(json.dumps(report()).encode())
            async with Browser() as browser:
                work = made.ask(browser)
                assert (await browser.head())[0] == 200
                result = await work
                assert (result.failures, result.node_id) == ([(NODE, "unreachable")], PRIMARY)

    run(scenario())


def test_the_primarys_own_engine_failing_takes_it_out(cluster):
    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            made.own.server.close()
            made.own_up = False
            made.follow()
            await soon(made.ready(PRIMARY))
            async with Browser() as browser:
                work = made.ask(browser)
                assert (await browser.head())[0] == 502
                assert error_of(await browser.body()) == "node_unreachable"
                assert (await work).failures == [(PRIMARY, "unreachable")]
            await soon(made.ready())

    run(scenario())


def test_a_request_that_waited_too_long_hears_that_all_are_busy(cluster, monkeypatch):
    limits = PlacementLimits(interactive_wait_s=0.3)
    monkeypatch.setattr(front_door, "Placement", functools.partial(Placement, limits=limits))

    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            await soon(made.ready(NODE))
            async with made.running(made.a), made.running(made.a), Browser() as browser:
                work = made.ask(browser)
                status, head = await browser.head()
                assert (status, error_of(await browser.body())) == (503, "server_overloaded")
                assert "retry-after: 0" in head
                assert (await work).outcome == "refused"
                assert len(made.a.requests) == 2
                made.door.close()  # writes what waits
                lines = (made.folder / "runtime" / "routing.jsonl").read_text("utf-8")
                row = json.loads(lines.splitlines()[0])
                assert (row["outcome"], row["error"]) == ("refused", "server_overloaded")
                assert row["node"] is None and row["duration_s"] >= 0.3

    run(scenario())


@pytest.mark.parametrize(
    "ready_delay",
    [
        pytest.param(0, id="ready"),
        pytest.param(
            1.1,
            id="slow-to-become-ready",
            marks=pytest.mark.xfail(strict=True, raises=TimeoutError, reason="bug #6509: setup uses soon()"),
        ),
    ],
)
def test_a_client_that_leaves_the_queue_gives_its_place_to_the_next(cluster, ready_delay):
    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            if ready_delay:
                made.a.tells.clear()
                asyncio.get_running_loop().call_later(ready_delay, made.a.tells.set)
            await soon(made.ready(NODE))
            async with Browser() as second, Browser() as third:
                async with made.running(made.a), made.running(made.a):
                    left = made.ask(second, text="left")
                    stays = made.ask(third, text="stays")
                    await asyncio.sleep(0.05)
                    assert not left.done()
                    assert not stays.done()
                    second.writer.transport.abort()
                    await soon(asyncio.wait({left}))
                    assert left.result().outcome == "client-gone"
                    made.a.hold.set()
                assert (await third.head())[0] == 200
                await stays
            assert [r["input"] for r in made.a.requests].count("left") == 0

    run(scenario())


def test_a_request_that_waits_or_streams_keeps_no_other_waiting(cluster):
    """The policy is free while a request is forwarded: others start, end and are refused."""

    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            home = await made.where("s1")
            busy, free = (made.a, made.b) if home == NODE else (made.b, made.a)
            async with made.running(busy, "s1"), made.running(busy, "s1"), Browser() as waits:
                work = made.ask(waits, "s1")  # up to 5 s for its home
                await asyncio.sleep(0)
                started = time.monotonic()
                for _ in range(5):
                    assert await made.where() == free.node_id
                assert time.monotonic() - started < 2
                assert not work.done()
                waits.writer.transport.abort()
                await soon(asyncio.wait({work}))

    run(scenario())


def test_a_removed_node_loses_its_requests_and_gets_no_new_ones(cluster):
    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            home = await made.where("s1")
            gone, stays = (made.a, made.b) if home == NODE else (made.b, made.a)
            gone.hold.clear()
            async with Browser() as browser:
                work = made.ask(browser, "s1")
                while not gone.running:
                    await asyncio.sleep(0.01)
                made.follow(stays)
                assert (await browser.head())[0] == 200
                assert await browser.body() == ANSWER
                assert (await work).node_id == stays.node_id
            assert await made.where("s1") == stays.node_id
            (made.folder / NODES_FILE).write_text("half a li", encoding="utf-8")
            made.door._read()
            assert made.door.active, "an unusable list changes nothing"
            made.follow()
            assert not made.door.active

    run(scenario())


def test_a_node_waits_for_its_self_test(cluster):
    async def scenario():
        async with cluster(listed=0) as made:
            made.write(made.a, tested=False)
            made.door.follow()
            await soon(made.ready(PRIMARY))
            while not made.a.checks:
                await asyncio.sleep(0.01)
            assert await made.where() == PRIMARY
            made.follow(made.a)
            await soon(made.ready(NODE, PRIMARY))

    run(scenario())


def test_two_server_errors_in_a_row_take_a_node_out_and_a_good_answer_between_them_keeps_it(
    cluster,
):
    async def scenario():
        async with cluster(listed=1) as made:
            await soon(made.ready(NODE, PRIMARY))

            async def turn(status):
                made.a.status = status
                async with Browser() as browser:
                    work = made.ask(browser)
                    assert (await browser.head())[0] == 200, "the primary's own model answers"
                    await browser.body()
                    return (await work).failures

            failed = [(NODE, "node-error")]
            assert [await turn(status) for status in (500, 200, 500)] == [failed, [], failed]
            assert NODE in made.door._placement._pool
            await turn(500)
            assert NODE not in made.door._placement._pool

    run(scenario())


def test_a_node_that_hangs_ends_only_what_does_not_move(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            await soon(made.ready(NODE, PRIMARY))
            made.door._forwarder._stall_s = 0.3
            made.a.hold.clear()
            async with Browser() as browser:
                work = made.ask(browser)
                while not made.a.running:
                    await asyncio.sleep(0.01)
                made.door._states.node(NODE).hung.set()
                assert (await browser.head())[0] == 200
                assert (await work).node_id == PRIMARY

    run(scenario())


@contextlib.asynccontextmanager
async def sessions(made, *groups, user="u"):
    """A running request on the first node for each of the session groups."""
    async with contextlib.AsyncExitStack() as stack:
        for group in groups:
            await stack.enter_async_context(made.running(made.a, group, user=user, group=group))
        yield


async def refused(made, **fields):
    """The error of a request that no node got, and after how many seconds it came."""
    started = time.monotonic()
    async with Browser() as browser:
        work = made.ask(browser, **fields)
        status, head = await browser.head()
        error = json.loads(await browser.body())["error"]
        assert (await work).outcome == "refused"
    assert status != 503 or "retry-after: 0" in head
    return status, error["code"], error["message"], time.monotonic() - started


def test_a_request_over_the_cap_of_its_user_waits_and_a_sub_agent_does_not_count(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            made.a.said["cap"] = 9
            await soon(made.ready(NODE))
            async with Browser() as fifth, sessions(made, "g1", "g2", "g3", "g4"):
                work = made.ask(fifth, "g5", group="g5", text="fifth")
                sub_agent = made.running(made.a, "sub-agent", group="g1")
                async with sub_agent, made.running(made.a, "g1", user="v", group="g1"):
                    assert made.a.running == 6, "three seats are free"
                    assert not work.done()
                assert "fifth" not in [r["input"] for r in made.a.requests]
                made.a.hold.set()
                assert (await fifth.head())[0] == 200
                assert await fifth.body() == ANSWER
                assert (await work).outcome == "finished"

    run(scenario())


def test_a_user_learns_the_place_of_their_own_request_only(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            await soon(made.ready(NODE))

            def place(user, session):
                return made.door.position(user, named_session_key({"thread-id": session}, {}, user))

            async with Browser() as one, Browser() as two:
                async with made.running(made.a, "r1"), made.running(made.a, "r2"):
                    works = [made.ask(one, "same", user="v"), made.ask(two, "same", user="w")]
                    await asyncio.sleep(0.05)
                    assert (place("v", "same"), place("w", "same")) == (1, 2)
                    assert place("u", "same") is None, "a thread's id alone tells nothing"
                    assert place("u", "r1") is None, "it runs"
                    assert made.door.position("v", None) is None
                    made.a.hold.set()
                await soon(asyncio.gather(*works))
                assert place("w", "same") is None

    run(scenario())


def test_the_cap_saved_in_admin_counts_at_once_and_for_the_waiting_too(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            made.a.said["cap"] = 9
            made.saved = {"user_cap": 1, "nodes": {}}
            await soon(made.ready(NODE))
            async with sessions(made, "g1"), Browser() as second:
                work = made.ask(second, "g2", group="g2")
                await asyncio.sleep(0.05)
                assert made.a.running == 1
                made.saved = {"user_cap": 2, "nodes": {}}
                made.door._states.node(NODE).wake.set()
                while made.a.running < 2:
                    await asyncio.sleep(0.01)
                assert not work.done()
                second.writer.transport.abort()
                await soon(asyncio.wait({work}))
                made.saved = {"user_cap": None, "nodes": {}}
                async with sessions(made, "g2", "g3", "g4"):
                    assert made.a.running == 4

    run(scenario())


async def until(right):
    while not right():
        await asyncio.sleep(0.01)


async def told(made, right):
    """The rows the gate wrote for Admin, once `right` says yes to them."""
    while True:
        found = PoolState(made.folder).fresh()
        if found is not None and right(found["nodes"]):
            assert found["primary"] == PRIMARY
            return found["nodes"]
        await asyncio.sleep(0.02)


def test_a_cap_lowered_in_admin_counts_at_once_and_ends_nothing(cluster, monkeypatch):
    monkeypatch.setattr(front_door, "EVERY_S", 0.05)

    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            made.a.said["cap"] = 3
            made.saved = {"nodes": {NODE: {"cap": 1}}}
            await soon(made.ready(NODE))
            async with sessions(made, "g1"), Browser() as second:
                work = made.ask(second, "g2", group="g2")
                await asyncio.sleep(0.05)
                assert made.a.running == 1, "the node offers three seats, Admin gives one"
                made.saved = None  # unreadable: the last cap stays
                made.door._states.node(NODE).wake.set()
                await asyncio.sleep(0.05)
                assert made.a.running == 1
                made.saved = {"nodes": {NODE: {"cap": None}}}
                made.door._states.node(NODE).wake.set()
                while made.a.running < 2:
                    await asyncio.sleep(0.01)
                made.saved = {"nodes": {NODE: {"cap": 1}}}
                made.door._states.follow_settings()
                await asyncio.sleep(0.05)
                assert made.a.running == 2 and not work.done(), "a lower cap ends no answer"
                rows = await asyncio.wait_for(
                    told(made, lambda nodes: nodes[NODE]["sessions"] == 2), 5
                )
                assert rows[NODE]["seats"] == 3, "what the node offers, not the cap"
                made.a.hold.set()
                assert await second.body() if (await second.head())[0] == 200 else False
                assert (await work).outcome == "finished"
            made.saved = {"nodes": {NODE: {"cap": 90}}}
            made.door._states.follow_settings()
            assert made.door._placement._pool[NODE][0] == 3, "a cap never adds seats"

    run(scenario())


@pytest.mark.parametrize(
    "saved",
    [
        {"nodes": {NODE: {"cap": 1}}},
        {"nodes": {NODE: {"drain": True}}},
        {"user_cap": 1, "nodes": {}},
    ],
    ids=["cap", "drain", "user-cap"],
)
def test_a_change_saved_while_requests_run_counts_for_the_seat_the_next_one_frees(
    cluster, monkeypatch, saved
):
    monkeypatch.setattr(node_states, "EVERY_S", 600)  # no check of a node reads the settings

    async def scenario():
        async with cluster(listed=1) as made, Browser() as third:
            made.own_up = False
            await soon(made.ready(NODE))
            async with sessions(made, "g1"):
                async with sessions(made, "g2"):
                    work = made.ask(third, "g3", group="g3")
                    await soon(until(lambda: len(made.door._placement._queue)))
                    made.saved = saved
                await soon(until(lambda: len(made.door._placement._running) == 1))
                await asyncio.sleep(0.05)
                assert made.a.running == 1 and not work.done()
                made.saved = {"nodes": {}}
            made.a.hold.set()
            assert (await asyncio.wait_for(third.head(), 5))[0] == 200
            assert (await work).node_id == NODE

    run(scenario())


def test_a_drain_saved_while_a_request_runs_or_waits_counts_for_its_next_node(cluster, monkeypatch):
    monkeypatch.setattr(node_states, "EVERY_S", 600)

    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            await soon(made.door._known.wait())
            home = await made.where("s1")
            first, second = (made.a, made.b) if home == NODE else (made.b, made.a)
            limits = made.door._placement._limits
            made.door._placement._limits = dataclasses.replace(limits, home_wait_s=0.2)
            async with made.running(first, "s1"), made.running(first, "s1"), Browser() as browser:
                work = made.ask(browser, "s1")
                await soon(until(lambda: len(made.door._placement._queue)))
                made.saved = {"nodes": {second.node_id: {"drain": True}}}
                assert (await asyncio.wait_for(browser.head(), 5))[0] == 200
                assert (await work).node_id == PRIMARY, "its wait for its home has ended"
            first.hold.set()

            made.saved = {"nodes": {}}
            second.hold.clear()  # it had no request for longer, so it gets the next session
            second.status = 503
            async with Browser() as browser:
                work = made.ask(browser, "s2")
                await soon(until(lambda: second.running))
                made.saved = {"nodes": {first.node_id: {"drain": True}}}
                second.hold.set()
                assert (await asyncio.wait_for(browser.head(), 5))[0] == 200
                result = await work
            assert (result.failures, result.node_id) == ([(second.node_id, "node-error")], PRIMARY)

    run(scenario())


def test_the_cap_of_the_primarys_own_model_can_be_lowered_too(cluster):
    async def scenario():
        async with cluster(cap=3) as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            made.follow()
            await soon(made.ready(PRIMARY))
            made.saved = {"nodes": {PRIMARY: {"cap": 1}}}
            async with made.running(made.own, "g1", group="g1"), Browser() as second:
                work = made.ask(second, "g2", group="g2")
                await asyncio.sleep(0.05)
                assert made.own.running == 1
                made.own.hold.set()
                assert (await second.head())[0] == 200
                await work
            made.saved = {"nodes": {}}
            async with (
                made.running(made.own, "g1", group="g1"),
                made.running(made.own, "g2", group="g2"),
            ):
                assert made.own.running == 2

    run(scenario())


def test_a_held_primary_is_draining_for_admin_and_a_new_cap_does_not_open_it(cluster, monkeypatch):
    monkeypatch.setattr(front_door, "EVERY_S", 0.05)
    monkeypatch.setattr(own_model, "EVERY_S", 0.05)

    async def scenario():
        async with cluster(cap=3) as made:

            def says(*row):
                return told(
                    made, lambda all_: (all_[PRIMARY]["state"], all_[PRIMARY]["seats"]) == row
                )

            await soon(made.ready(NODE, OTHER, PRIMARY))
            await soon(says("ready", 3))
            made.held = "a job runs"
            await soon(says("draining", None))
            made.saved = {"nodes": {PRIMARY: {"cap": 1}}}
            made.door._states.follow_settings()
            assert PRIMARY not in made.door._placement._pool
            made.held = ""
            await soon(says("ready", 3))
            assert made.door._placement.room(PRIMARY)[0] == 1

    run(scenario())


def test_admin_reads_the_states_and_the_last_errors_and_a_restart_keeps_these(cluster, monkeypatch):
    monkeypatch.setattr(front_door, "EVERY_S", 0.05)

    async def scenario():
        async with cluster() as made:
            made.own_up = False
            started = time.time()
            await soon(made.ready(NODE, OTHER))
            made.saved = {"nodes": {OTHER: {"drain": True}}}
            made.door._states.follow_settings()

            def settled(nodes):
                return nodes[OTHER]["state"] == "draining" and nodes[PRIMARY]["error"]

            rows = await asyncio.wait_for(told(made, settled), 5)
            assert rows[NODE] == {
                "state": "ready",
                "reason": "",
                "version": "1",
                "seats": CAP,
                "sessions": 0,
                "error": None,
            }
            assert rows[OTHER]["reason"] == "admin" and rows[OTHER]["error"] is None
            assert rows[PRIMARY]["state"] == "down" and rows[PRIMARY]["seats"] is None
            assert rows[PRIMARY]["error"]["reason"] == "unreachable"
            made.a.status = 500
            async with Browser() as browser:
                work = made.ask(browser)
                await browser.head()
                await work
            rows = await asyncio.wait_for(told(made, lambda nodes: nodes[NODE]["error"]), 5)
            error = rows[NODE]["error"]
            assert error["reason"] == "node-error"
            assert started <= error["time"] <= time.time()
            file = PoolState(made.folder).path
            assert file.stat().st_mode & 0o777 == 0o600
            file.write_text(json.dumps({**json.loads(file.read_text()), "time": 1.0}))
            made.a.status = 200
            await made.open()
            rows = await asyncio.wait_for(
                told(made, lambda nodes: nodes.get(NODE, {}).get("state") == "ready"), 5
            )
            assert rows[NODE]["error"] == error

    run(scenario())


@pytest.mark.parametrize(
    "text", ["", "[]", "{}", '{"version": 2}', '{"version": 1, "time": 1, "primary": "p"}']
)
def test_a_state_file_that_cannot_be_used_says_nothing(tmp_path, text):
    state = PoolState(tmp_path)
    assert (state.read(), state.errors(), state.fresh()) == (None, {}, None)
    state.path.parent.mkdir()
    state.path.write_text(text, encoding="utf-8")
    assert (state.read(), state.errors(), state.fresh()) == (None, {}, None)


def test_each_class_has_its_longest_wait_and_a_running_answer_has_none(cluster, monkeypatch):
    limits = PlacementLimits(interactive_wait_s=0.3, background_wait_s=0.9, promote_after_s=0.1)
    monkeypatch.setattr(front_door, "Placement", functools.partial(Placement, limits=limits))

    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            await soon(made.ready(NODE))
            made.a.hold.clear()
            async with Browser() as one, Browser() as two:
                runs = [made.ask(one, "g1", text="one"), made.ask(two, "g2", text="two")]
                while made.a.running < 2:
                    await asyncio.sleep(0.01)
                answers = await asyncio.gather(
                    refused(made, text="typed"),
                    refused(made, text="night", klass=BACKGROUND),
                )
                assert [answer[:2] for answer in answers] == [(503, "server_overloaded")] * 2
                typed, night = (answer[3] for answer in answers)
                assert 0.3 <= typed < night
                assert night >= 0.9
                assert not any(work.done() for work in runs)
                made.a.hold.set()
                for browser, work in zip((one, two), runs, strict=True):
                    assert (await browser.head())[0] == 200
                    assert await browser.body() == ANSWER
                    assert (await work).outcome == "finished"

    run(scenario())


def test_a_client_that_repeats_a_request_does_not_wait_again(cluster, monkeypatch):
    limits = PlacementLimits(interactive_wait_s=0.6)
    monkeypatch.setattr(front_door, "Placement", functools.partial(Placement, limits=limits))

    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            made.a.said["cap"] = 9
            made.saved = {"user_cap": 1, "nodes": {}}
            await soon(made.ready(NODE))
            async with sessions(made, "g1"):
                first = await refused(made, session="g2", group="g2")
                assert first[:2] == (503, "user_sessions_busy")
                assert "1 session running" in first[2] and "waited 1 s" in first[2]
                assert first[3] >= 0.6
                for _ in range(3):
                    again = await refused(made, session="g2", group="g2")
                    assert again[:3] == first[:3]
                    assert again[3] < first[3]
                other = await refused(made, session="g2", group="g2", text="other")
                assert other[3] >= 0.6
                made.a.hold.set()
            made.a.hold.set()
            assert await made.where("g2", group="g2") == NODE, "a free seat is given at once"

    run(scenario())


def test_a_repetition_whose_node_fails_gets_the_nodes_answer(cluster, monkeypatch):
    limits = PlacementLimits(interactive_wait_s=0.6)
    monkeypatch.setattr(front_door, "Placement", functools.partial(Placement, limits=limits))

    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            made.a.said["cap"] = 9
            made.saved = {"user_cap": 1, "nodes": {}}
            await soon(made.ready(NODE))
            async with sessions(made, "g1"):
                assert (await refused(made, session="g2", group="g2"))[0] == 503
                made.a.hold.set()
            made.a.status = 503
            async with Browser() as browser:
                work = made.ask(browser, "g2", group="g2")
                status, head = await asyncio.wait_for(browser.head(), 10)
                assert (status, await browser.body()) == (503, b"full")
                assert "retry-after: 9" in head
                assert (await work).failures == [(NODE, "node-error")]

    run(scenario())


def test_a_waiting_request_that_no_node_has_room_for_any_more_hears_the_length(
    cluster, monkeypatch
):
    limits = PlacementLimits(interactive_wait_s=0.5)
    monkeypatch.setattr(front_door, "Placement", functools.partial(Placement, limits=limits))

    async def scenario():
        async with cluster() as made:
            made.own_up = False
            made.b.said["longest"] = 700
            await soon(made.ready(NODE, OTHER))
            long = "x" * 16 * 800
            async with made.running(made.a, text=long), made.running(made.a, text=long):
                waits = asyncio.ensure_future(refused(made, text=long))
                await asyncio.sleep(0.05)
                made.follow(made.b)
                status, code, message, _ = await waits
                assert (status, code) == (400, "context_length_exceeded")
                assert "700 tokens" in message

    run(scenario())


def test_a_node_that_is_gone_when_its_request_is_sent_is_no_busy_node(cluster, monkeypatch):
    async def scenario():
        async with cluster(listed=1) as made:
            made.own_up = False
            await soon(made.ready(NODE))
            with monkeypatch.context() as patched:
                patched.setattr(made.door, "_node", lambda _: None)
                assert (await refused(made))[:2] == (502, "node_unreachable")
            assert await made.where() == NODE, "its seat is free again"

    run(scenario())


FROZEN = {"state": "unhealthy", "cap": None, "longest": None}
LONG = "word " * 540  # 135 tokens at least, 900 as it is usually counted


@pytest.mark.parametrize("left", [0, 1])
def test_the_primarys_own_engine_that_freezes_keeps_no_request(cluster, monkeypatch, left):
    monkeypatch.setattr(node_state, "HUNG_S", 0.3)
    monkeypatch.setattr(own_model, "EVERY_S", 0.1)

    async def scenario():
        async with cluster(listed=1) as made:
            await soon(made.ready(NODE, PRIMARY))
            made.door._forwarder._stall_s = 0.3
            made.follow()
            assert await made.where("s1") == PRIMARY
            made.own.hold.clear()
            async with Browser() as browser:
                work = made.ask(browser, "s1")
                while not made.own.running:
                    await asyncio.sleep(0.01)
                if left:
                    made.follow(made.a)
                    await soon(made.ready(NODE, PRIMARY))
                await asyncio.sleep(0.5)
                assert not work.done(), "a slow answer of an engine that is well goes on"
                made.own.said = FROZEN  # its gate still answers, and names no model
                status, _ = await asyncio.wait_for(browser.head(), 5)
                body = await browser.body()
                assert status == (200 if left else 502)
                assert body == ANSWER if left else error_of(body) == "node_unreachable"
                assert (await work).failures == [(PRIMARY, "lost")]
            assert made.door._placement._running == {}

    run(scenario())


def test_a_retry_whose_last_node_goes_away_gets_the_first_nodes_answer(cluster):
    async def scenario():
        async with cluster() as made:
            made.own_up = False
            await soon(made.ready(NODE, OTHER))
            await soon(made.door._known.wait())
            home = await made.where("s1")
            first, second = (made.a, made.b) if home == NODE else (made.b, made.a)
            assert await made.where("s2") == second.node_id
            async with made.running(second, "s2"), made.running(second, "s2"), Browser() as browser:
                first.status = 503
                work = made.ask(browser, "s1")
                while not len(made.door._placement._queue):
                    await asyncio.sleep(0.01)
                made.follow(first)
                status, head = await asyncio.wait_for(browser.head(), 2)
                assert (status, await browser.body()) == (503, b"full")
                assert "retry-after: 9" in head
                assert (await work).failures == [(home, "node-error")]

    run(scenario())


def test_a_prompt_too_long_for_all_hears_it_once_the_nodes_are_known(cluster):
    async def scenario():
        async with cluster() as made, Browser() as browser:
            work = made.ask(browser, text="x " * 1000 * 17)
            await asyncio.sleep(0)
            assert made.door._placement._pool == {}, "the gate has just started"
            status, _ = await asyncio.wait_for(browser.head(), 3)
            assert (status, error_of(await browser.body())) == (400, "context_length_exceeded")
            assert (await work).outcome == "refused"
            assert not len(made.door._placement._queue)

    run(scenario())


def test_a_long_prompt_waits_for_a_node_that_has_not_been_asked_yet(cluster):
    async def scenario():
        made = cluster()
        made.a.said["longest"] = 500
        made.b.tells.clear()
        async with made:
            made.own_up = False
            await soon(made.ready(NODE))
            async with Browser() as browser:
                work = made.ask(browser, text="x" * 16 * 600)
                await asyncio.sleep(0.2)
                assert not work.done()
                made.b.tells.set()
                assert (await asyncio.wait_for(browser.head(), 3))[0] == 200
                assert (await work).node_id == OTHER

    run(scenario())


def test_a_request_that_waits_for_the_largest_node_goes_on_without_it(cluster):
    async def scenario():
        made = cluster()
        made.a.said["longest"] = 500
        async with made:
            made.own_up = False
            await soon(made.ready(NODE, OTHER))
            await soon(made.door._known.wait())
            async with (
                made.running(made.b, text=LONG),
                made.running(made.b, text=LONG),
                Browser() as browser,
            ):
                work = made.ask(browser, text=LONG)
                while not len(made.door._placement._queue):
                    await asyncio.sleep(0.01)
                made.follow(made.a)
                assert (await asyncio.wait_for(browser.head(), 3))[0] == 200
                assert (await work).node_id == NODE

    run(scenario())


def test_a_hold_of_the_primary_counts_for_the_next_request_and_not_for_the_running_one(cluster):
    async def scenario():
        async with cluster(listed=1) as made:
            await soon(made.ready(NODE, PRIMARY))
            made.follow()
            assert await made.where("s1") == PRIMARY
            made.follow(made.a)
            await soon(made.ready(NODE, PRIMARY))
            made.own.hold.clear()
            async with Browser() as browser:
                work = made.ask(browser, "s1")
                while not made.own.running:
                    await asyncio.sleep(0.01)
                made.held = "a job runs"
                assert await made.where("s1") == NODE, "no check has seen the hold yet"
                made.own.hold.set()
                assert (await browser.head())[0] == 200
                assert await browser.body() == ANSWER
                assert (await work).node_id == PRIMARY
            made.held = ""
            await asyncio.wait_for(made.ready(NODE, PRIMARY), 5)  # the next check

    run(scenario())


def test_no_change_of_the_nodes_sends_a_waiting_request_to_a_held_primary(cluster, monkeypatch):
    monkeypatch.setattr(own_model, "EVERY_S", 600)  # no check of the own model sees the hold

    async def scenario():
        async with cluster() as made:
            await soon(made.ready(NODE, OTHER, PRIMARY))
            home = await made.where("s1")
            gone, stays = (made.a, made.b) if home == NODE else (made.b, made.a)
            async with contextlib.AsyncExitStack() as full, Browser() as browser:
                for node in (made.a, made.b):
                    node.hold.clear()
                for _ in range(2 * CAP):
                    other = await full.enter_async_context(Browser())
                    made.ask(other, user="v", group="g")
                while made.a.running + made.b.running < 2 * CAP:
                    await asyncio.sleep(0.01)
                work = made.ask(browser, "s1")
                await asyncio.sleep(0.1)
                assert made.door._placement.waiting(), "it waits for its home"
                made.held = "a job runs"
                made.follow(stays)
                await asyncio.sleep(0.3)
                assert made.own.requests == [], "the home is gone, and the primary is held"
                assert not work.done()
                stays.hold.set()
                assert (await browser.head())[0] == 200
                assert await browser.body() == ANSWER
                assert (await work).node_id == stays.node_id
            assert gone.node_id not in made.door._placement._pool
            made.held = ""
            await made.door._own.check()
            assert PRIMARY in made.door._placement._pool, "the end of the hold brings it back"

    run(scenario())


def test_with_all_nodes_out_and_the_primary_held_a_request_waits_and_hears_why(
    cluster, monkeypatch
):
    limits = PlacementLimits(interactive_wait_s=0.5)
    monkeypatch.setattr(front_door, "Placement", functools.partial(Placement, limits=limits))
    monkeypatch.setattr(own_model, "EVERY_S", 0.1)

    async def scenario():
        async with cluster(listed=1) as made:

            async def refusal():
                began = time.monotonic()
                async with Browser() as browser:
                    work = made.ask(browser)
                    status, head = await browser.head()
                    body = json.loads(await browser.body())["error"]
                    assert (await work).outcome == "refused"
                    assert status == 503 and "retry-after: 0" in head
                    return body["code"], body["message"], time.monotonic() - began

            await soon(made.ready(NODE, PRIMARY))
            made.held = "a job runs"
            async with made.running(made.a), made.running(made.a):
                assert (await refusal())[0] == "server_overloaded", "the node is only full"
            made.saved = {"nodes": {NODE: {"drain": True}}}
            async with Browser() as browser:
                work = made.ask(browser, text="released")
                await asyncio.sleep(0.2)
                assert not work.done()
                made.held = ""
                assert (await browser.head())[0] == 200
                await browser.body()
                assert (await work).node_id == PRIMARY
            made.held = "a job runs"
            made.door._waited_out._ended.clear()
            code, message, took = await refusal()
            assert (code, message) == ("server_held", "a job runs") and took >= 0.5
            code, message, took = await refusal()
            assert (code, message) == ("server_held", "a job runs") and took < 0.4

    run(scenario())
