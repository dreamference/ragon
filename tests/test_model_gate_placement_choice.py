"""The account's own view of where its sessions run, and the refusal of a node (FrontDoor R48).

`GET /ragon/v1/sessions/placement` says that the account's next session runs on the primary. A
client of 0.9.11 or older chooses a node with `POST {"node": ...}`: any but the primary is refused.
The two in-process gates of `test_model_gate_placement` stand in for a primary and a secondary.
"""

import asyncio
import json

import pytest
from test_model_gate_placement import (
    ALICE,
    TEXT,
    attach_at,
    body,
    cluster,
    fixed_memory,  # noqa: F401 - autouse: a fixed MemAvailable
    node_call,
    refused_at,
    run,
    say,
    status,
)

from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_service import ModelGateService

PATH = mgp.CHOICE_PATH


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


async def ask(c, to, method, doc=None, bearer=ALICE):
    """A client call: the account's bearer, no node signature."""
    return await node_call(c, to, method, PATH, doc, bearer, sign=False)


def answer_of(raw):
    return status(raw), json.loads(body(raw))


def test_the_view_says_the_next_session_runs_on_the_primary_and_lists_no_other_node(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            c.nodes["P"]["gate"].placement.remember_last("alice", "S")
            return answer_of(await ask(c, "P", "GET"))

    code, view = run(go())
    assert code == 200 and view["primary"] == "P" and view["choice"] is None
    assert view["next"] == {"node": "P", "reason": mgp.ON_PRIMARY}
    (node,) = view["nodes"]
    assert node["node"] == "P" and node["primary"]
    assert all(node[key] for key in ("up", "admitting", "model_up", "room"))
    assert "host" not in json.dumps(view) and "127.0.0.1" not in json.dumps(view)


@pytest.mark.parametrize("node", ["S", "nope", 7])
def test_asking_for_another_node_is_refused_with_the_reason_and_changes_nothing(
    tmp_path, quiet, node
):
    async def go():
        async with cluster(tmp_path) as c:
            answer = answer_of(await ask(c, "P", "POST", {"node": node}))
            reader, writer, _ = await attach_at(c.nodes["P"], ALICE)
            await say(reader, writer, b"on P")
            writer.close()
            return answer, c.frames("P"), c.frames("S")

    (code, document), primary, secondary = run(go())
    assert code == 409 and document["error"]["code"] == "sessions_on_primary_only"
    # The same words for a node that exists and one that does not.
    assert document["error"]["message"] == mgp.NODE_REFUSED.format(primary="P")
    assert "nodes only compute the model" in mgp.NODE_REFUSED
    assert "runs on the primary, P." in document["error"]["message"]
    assert primary == [(TEXT, b"on P")] and secondary == []
    assert "session on a node refused user=alice" in quiet


@pytest.mark.parametrize("node", [None, "auto", "P"])
def test_asking_for_no_node_or_for_the_primary_is_accepted(tmp_path, node):
    async def go():
        async with cluster(tmp_path) as c:
            return answer_of(await ask(c, "P", "POST", {"node": node}))

    assert run(go()) == (200, {"choice": None})


def test_the_view_says_when_no_session_can_start(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.MAINTENANCE_FILE).write_text('{"active": true}')
            return answer_of(await ask(c, "P", "GET"))[1]["next"]

    following = run(go())
    assert following["refused"] == "maintenance" and following["message"]


def test_plain_http_from_another_machine_is_refused_before_the_bearer(tmp_path, monkeypatch):
    monkeypatch.setattr(ModelGateService, "is_loopback", classmethod(lambda cls, peer: False))

    async def go():
        async with cluster(tmp_path) as c:
            reader, writer = await asyncio.open_connection("127.0.0.1", c.nodes["P"]["port"])
            data = json.dumps({"node": "S"}).encode()
            head = (
                f"POST {PATH} HTTP/1.1\r\nHost: p\r\nAuthorization: Bearer {ALICE}\r\n"
                f"Content-Length: {len(data)}\r\nConnection: close\r\n\r\n"
            )
            writer.write(head.encode() + data)
            await writer.drain()
            answer = await asyncio.wait_for(reader.read(), 5)
            writer.close()
            return answer

    answer = run(go())
    assert status(answer) == 403 and b"https_required" in body(answer)


@pytest.mark.parametrize("bearer", [None, "sk-ragon-nobody"])
def test_the_route_needs_the_accounts_own_bearer(tmp_path, bearer):
    async def go():
        async with cluster(tmp_path) as c:
            got = await ask(c, "P", "GET", bearer=bearer)
            post = await ask(c, "P", "POST", {"node": "S"}, bearer)
            return got, post

    got, post = run(go())
    assert status(got) == 401 and status(post) == 401


def test_a_secondary_names_the_primary_and_a_bad_body_or_method_is_refused(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            at_secondary = answer_of(await ask(c, "S", "GET"))
            no_node = await ask(c, "P", "POST", {"other": 1})
            not_json = await node_call(c, "P", "POST", PATH, None, ALICE, sign=False)
            put = await ask(c, "P", "PUT", {"node": "S"})
            return at_secondary, no_node, not_json, put

    at_secondary, no_node, not_json, put = run(go())
    assert at_secondary == (
        421,
        {"error": {"message": "Ask the primary.", "code": "not_primary", "primary": "P"}},
    )
    assert status(no_node) == 400 and status(not_json) == 400
    assert status(put) == 405


def test_deeply_nested_json_is_a_bad_request_not_a_recursion_error(tmp_path, monkeypatch):
    # The node body limit keeps such a body out today; the parse must not depend on it.
    monkeypatch.setattr(mgp, "BODY_LIMIT", 1 << 20)

    async def go():
        async with cluster(tmp_path) as c:
            return await node_call(
                c, "P", "POST", PATH, None, ALICE, sign=False, raw=b"[" * 100_000
            )

    assert status(run(go())) == 400


def test_without_placement_the_route_is_not_found(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.PLACEMENT_FILE).unlink()
            return await ask(c, "P", "GET")

    assert status(run(go())) == 404


def test_an_unusable_placement_file_is_not_taken_for_a_single_box(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.PLACEMENT_FILE).write_text("{")
            return await ask(c, "P", "GET")

    assert status(run(go())) == 503


def test_a_full_primary_takes_no_account_that_was_not_last_there(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            place = c.nodes["P"]["gate"].placement
            place.sessions = 1
            place.remember_last("alice", "S")
            attach = [await refused_at(c.nodes[entry], ALICE) for entry in ("P", "S")]
            full = answer_of(await ask(c, "P", "GET"))[1]["next"]
            place.remember_last("alice", "P")
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            await say(reader, writer, b"mine")
            writer.close()
            return attach, full, answer_of(await ask(c, "P", "GET"))[1]["next"], head

    attach, full, last_here, head = run(go())
    assert [status(answer) for answer in attach] == [503, 503]
    assert b"no_node" in body(attach[0])
    assert full["refused"] == "no_node" and last_here["node"] == "P" and status(head) == 101


def test_a_single_box_with_a_capacity_is_full_and_one_without_is_not(tmp_path):
    def single(**more):
        return mgp.GatePlacement.parse({"node_id": "P", "role": "primary", "peers": [], **more})

    place = mgp.GatePlacement(str(tmp_path))
    place.sessions = 40
    capped = place.place(single(capacity=40), "alice", None)
    assert (capped.kind, capped.code) == (mgp.REFUSE, "no_node")
    generated = single(**{mgp.GENERATED_KEY: mgp.GENERATED_BY})
    assert place.place(generated, "alice", None).kind == mgp.LOCAL
