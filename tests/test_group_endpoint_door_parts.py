"""The parts of the primary's door by themselves: a request's length, its user, the nodes' list."""

import asyncio
import json
import sys

import pytest

from dreamference.node.group_endpoint import node_state
from dreamference.node.group_endpoint.door_nodes import (
    NODES_FILE,
    SERVED_FILE,
    DoorNode,
    read_door_nodes,
)
from dreamference.node.group_endpoint.door_request import DoorRequest, anonymous
from dreamference.node.group_endpoint.own_model import OwnModel
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.request_length import request_length
from dreamference.vllm_server.model_gate_report import ModelGateReport
from dreamference.vllm_server.model_gate_service import ModelGateService

NODE = "0b9e6f1c-3f64-4b58-9d3e-000000000001"
ROW = {"host": "192.0.2.7", "port": 18200, "tested": True}
PASSED = {"version": "1", "build": "b", "primary": "p"}


def test_a_length_that_may_refuse_a_request_is_never_too_high():
    """A run of spaces and an image as text have few tokens for their bytes."""
    words = "word " * 1600
    shortest, usual = request_length({"input": words, "tools": [{"description": "x" * 160}]})
    assert (shortest, usual) == ((1600 * 4 + 160) // 16, (8000 + 160) // 3)
    assert request_length({"input": " " * 10**6})[0] == 0
    image = {"content": [{"image_url": {"url": "data:image/png;base64," + "A" * 10**6}}]}
    assert request_length({"messages": [image]}) == (0, 0)
    assert request_length({"model": "m" * 999, "metadata": {"a": "b" * 999}}) == (0, 0)


def test_a_request_knows_its_session_and_a_node_does_not_learn_the_user():
    headers = [(b"content-type", b"application/json"), (b"session-id", b"t-1")]
    body = json.dumps({"input": "hi", "user": "marie"}).encode()
    asked = DoorRequest.build("/v1/responses", headers, body, "user-7", None)
    assert asked.session
    assert asked.group
    assert b"marie" not in asked.forward.body
    unnamed = DoorRequest.build("/v1/responses", headers[:1], body, "user-7", None)
    assert (unnamed.session, unnamed.group) == (None, None)


def test_the_start_of_a_conversation_stays_on_the_primary():
    """The engine binds one session to a key: two conversations that begin alike share a start."""
    body = json.dumps({"input": "hi"}).encode()
    unnamed = DoorRequest.build("/v1/responses", [], body, "user-7", None)
    assert unnamed.start and not unnamed.start.later
    sent = repr(unnamed.forward)
    assert unnamed.start.key not in sent and "prompt_cache_key" not in sent
    named = DoorRequest.build("/v1/responses", [(b"thread-id", b"t")], body, "user-7", None)
    assert named.session and named.start is None


@pytest.mark.parametrize(
    "body", [b"", b"[]", b"{", b'"text"', b"\xff", b'{"model": "m+adapter", "input": "hi"}']
)
def test_a_body_that_no_node_could_answer_is_left_to_the_gate(body):
    with pytest.raises(ValueError):
        DoorRequest.build("/v1/responses", [], body, "user-7", None)


def test_two_machines_without_a_credential_are_two_users():
    assert anonymous("192.0.2.1") != anonymous("192.0.2.2")
    assert "192.0.2.1" not in anonymous("192.0.2.1")


def test_the_list_of_the_nodes(tmp_path):
    assert read_door_nodes(tmp_path) == {}
    path = tmp_path / NODES_FILE
    row = {**ROW, **PASSED}
    path.write_text(json.dumps({"version": 1, "nodes": {NODE: row}}), encoding="utf-8")
    (tmp_path / SERVED_FILE).write_text('{"version": "1", "build": "p"}', encoding="utf-8")
    passed = DoorNode("192.0.2.7", 18200, True, "", ("1", "b"))
    assert read_door_nodes(tmp_path) == {NODE: passed}


@pytest.mark.parametrize(
    "speed,known",
    [
        (41.5, 41.5),
        (40, 40.0),
        *((wrong, None) for wrong in (None, 0, -1, True, "41", [], 10**400, float("nan"))),
        (float("inf"), None),
    ],
)
def test_a_speed_that_cannot_be_used_does_not_hold_a_node_out(tmp_path, speed, known):
    (tmp_path / SERVED_FILE).write_text('{"version": "1", "build": "p"}', encoding="utf-8")
    rows = {NODE: {**ROW, **PASSED, "speed": speed}}
    (tmp_path / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}))
    listed = DoorNode("192.0.2.7", 18200, True, "", ("1", "b"), known)
    assert read_door_nodes(tmp_path) == {NODE: listed}


@pytest.mark.parametrize(
    "row,served,problem",
    [
        ({}, {"version": "1", "build": "other"}, "model"),
        ({}, {"version": "2", "build": "p"}, "version"),
        ({}, None, ""),
        ({}, {"version": "1"}, ""),
        ({"version": None}, {"version": "1", "build": "p"}, ""),
        ({"build": None}, {"version": "1", "build": "p"}, ""),
        ({"primary": None}, {"version": "1", "build": "p"}, ""),
    ],
)
def test_a_pass_counts_only_for_what_the_primary_serves(tmp_path, row, served, problem):
    """And only in a row that says what was tested; an old one is tested again."""
    rows = {NODE: {**ROW, **PASSED, **row}}
    (tmp_path / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}))
    if served is not None:
        (tmp_path / SERVED_FILE).write_text(json.dumps(served))
    assert read_door_nodes(tmp_path) == {NODE: DoorNode("192.0.2.7", 18200, False, problem)}


def test_a_pass_counts_only_for_the_version_of_a_gate_that_was_replaced_alone(tmp_path):
    """The gate is newer than the model start that wrote what the primary serves (#7123)."""
    rows = {NODE: {**ROW, **PASSED}}
    (tmp_path / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}))
    (tmp_path / SERVED_FILE).write_text(json.dumps({"version": "1", "build": "p"}))
    (tmp_path / "gate-version.json").write_text(json.dumps({"version": "2"}))
    assert read_door_nodes(tmp_path) == {NODE: DoorNode(ROW["host"], ROW["port"], False, "version")}


def test_the_door_ignores_a_non_string_gate_version(tmp_path):
    rows = {NODE: {**ROW, **PASSED}}
    (tmp_path / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}))
    (tmp_path / SERVED_FILE).write_text(json.dumps({"version": "1", "build": "p"}))
    (tmp_path / "gate-version.json").write_text(json.dumps({"version": 2}))
    assert read_door_nodes(tmp_path) == {
        NODE: DoorNode(ROW["host"], ROW["port"], True, "", ("1", "b"))
    }


@pytest.mark.parametrize(
    "text",
    [
        "",
        "{",
        "[]",
        "null",
        json.dumps({"version": 2, "nodes": {}}),
        json.dumps({"version": 1}),
        json.dumps({"version": 1, "nodes": []}),
        json.dumps({"version": 1, "nodes": {"../x": ROW}}),
        *(
            json.dumps({"version": 1, "nodes": {NODE: {**ROW, **wrong}}})
            for wrong in (
                {"host": ""},
                {"host": 1},
                {"port": 0},
                {"port": 65536},
                {"port": True},
                {"port": "1"},
                {"tested": 1},
            )
        ),
    ],
)
def test_a_list_that_cannot_be_used_is_not_an_empty_one(tmp_path, text):
    """An empty one would take the nodes away from all users."""
    (tmp_path / NODES_FILE).write_text(text, encoding="utf-8")
    assert read_door_nodes(tmp_path) is None


def report(**fields):
    known = {"state": "ok", "hold": None, "node_id": "p", "version": "1", "build": "b"}
    load = {"sessions_busy": 0, "queue": 0, "sessions_total": 2, "max_context": 100}
    return {**known, **load, "marks_every_s": None, "histories": None, **fields}


def test_the_own_model_is_in_the_pool_while_it_answers():
    said = {}
    pool = Placement("p")

    async def ask(_seen):
        if not said:
            raise OSError("no engine")
        return said

    async def scenario():
        own = OwnModel(pool, "p", ask, lambda _step: None, str)
        await own.check()
        assert pool.largest() is None
        said.update(report())
        await own.check()
        assert pool.largest() == 100
        said.clear()
        await own.check()
        assert pool.largest() == 100, "one missed check takes nothing out"
        await own.check()
        assert pool.largest() is None
        # SGLang and vLLM: no load, no cap, but a model; without one the machine has none to use.
        said.update(report(state="unhealthy", sessions_total=None))
        await own.check()
        assert pool.largest() == 100
        assert len([pool.arrive("u", None, 1)[1].sent for _ in range(50)]) == 50
        said.update(report(max_context=None))
        await own.check()
        assert pool.largest() == sys.maxsize
        own.failed("node-error")
        assert pool.largest() == sys.maxsize, "an engine that answered with an error is there"
        own.failed("unreachable")
        assert pool.largest() is None

    asyncio.run(scenario())


def test_the_own_models_requests_end_when_it_is_gone_or_hangs(monkeypatch):
    monkeypatch.setattr(node_state, "HUNG_S", 0.0)
    said = report()

    async def ask(_seen):
        if not said:
            raise OSError("nobody there")
        return said

    async def scenario():
        seen = []
        own = OwnModel(Placement("p"), "p", ask, lambda _step: seen.append(own.lost.is_set()), str)

        async def checks(count, **fields):
            said.clear()
            said.update(fields)
            for _ in range(count):
                await own.check()
            return own.lost.is_set(), own.hung.is_set()

        frozen = report(state="unhealthy", sessions_total=None, max_context=None)
        assert await checks(1, **report()) == (False, False)
        assert await checks(1, **frozen) == (False, False), "one missed check says nothing"
        assert await checks(1, **frozen) == (False, True)
        assert await checks(1, **report()) == (False, False)
        held = {**frozen, "hold": {"kind": "benchmark"}}
        assert await checks(3, **held) == (False, False), "a held engine may be stopped on purpose"
        assert await checks(1, **report()) == (False, False)
        before = own.lost
        assert (await checks(2))[0]
        assert await checks(1, **report()) == (False, False)
        assert before.is_set() and own.lost is not before, "the next requests have a new one"
        assert seen[-1] is False, "also those that are sent as it enters the pool"

    asyncio.run(scenario())


def test_the_gates_own_report_shows_an_engine_that_freezes(monkeypatch, tmp_path):
    """The gate's real report, about an engine that takes a connection and says nothing more."""
    monkeypatch.setattr(node_state, "HUNG_S", 0.0)
    frozen = asyncio.Event()

    async def engine(reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        if frozen.is_set():
            await reader.read()  # until the gate gives up
        else:
            models = json.dumps({"data": [{"id": "m", "max_model_len": 100}]}).encode()
            body = models if b" /v1/models " in head else b"ragon:batch 2\n"
            writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n%b" % (len(body), body))
        writer.close()

    async def scenario():
        server = await asyncio.start_server(engine, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", port), str(tmp_path))
        pool = Placement("p")
        gate_report = ModelGateReport(gate, ("127.0.0.1", 0), tmp_path)
        own = OwnModel(pool, "p", gate_report.report, lambda _step: None, str)
        await own.check()
        assert pool.largest() == 100
        frozen.set()
        for _ in range(2):
            await own.check()
        assert pool.largest() is None
        assert own.hung.is_set() and not own.lost.is_set()
        frozen.clear()
        await own.check()
        assert pool.largest() == 100 and not own.hung.is_set()
        server.close()

    asyncio.run(scenario())
