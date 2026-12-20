"""The account's own placement view and its one-shot choice (remote sessions §7.2, owner ruling S22).

`GET /ragon/v1/sessions/placement` says where the account's next attach goes and why; `POST` with
`{"node": ...}` makes the next attach go to that node (or, with `auto`, to the least loaded). The
two in-process gates of `test_model_gate_placement` stand in for a primary and a secondary.
"""

import asyncio
import json
import time

import pytest
from test_model_gate_placement import (
    ALICE,
    BOB,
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


def set_rules(c, rules):
    path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
    data = json.loads(path.read_text())
    data["rules"] = rules
    path.write_text(json.dumps(data))


def test_the_view_says_where_the_next_attach_goes_and_lists_the_nodes(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            return answer_of(await ask(c, "P", "GET"))

    code, view = run(go())
    assert code == 200 and view["primary"] == "P" and view["choice"] is None
    assert view["next"] == {"node": "P", "reason": mgp.LEAST_LOADED}
    assert [n["node"] for n in view["nodes"]] == ["P", "S"]
    assert all(n["up"] and n["admitting"] and n["model_up"] and n["room"] for n in view["nodes"])
    assert "host" not in json.dumps(view) and "127.0.0.1" not in json.dumps(view)


def test_a_chosen_node_takes_the_next_attach_once_and_then_stays_as_the_last_node(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            chosen = answer_of(await ask(c, "P", "POST", {"node": "S"}))
            view = answer_of(await ask(c, "P", "GET"))[1]
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            echoed = await say(reader, writer, b"on S")
            writer.close()
            await asyncio.sleep(0.1)
            after = answer_of(await ask(c, "P", "GET"))[1]
            return chosen, view, head, echoed, c.frames("S"), after

    chosen, view, head, echoed, secondary, after = run(go())
    assert chosen == (200, {"choice": "S", "expires_in": int(mgp.CHOICE_TTL_S)})
    assert view["choice"] == "S" and view["next"] == {"node": "S", "reason": mgp.CHOSEN}
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"on S")
    assert secondary == [(TEXT, b"on S")]
    # Spent: the next attach goes to the last node, which is now S.
    assert after["choice"] is None and after["next"] == {"node": "S", "reason": mgp.LAST}
    assert "placement choice user=alice node=S" in quiet
    assert "session placed user=alice node=S reason=chosen" in quiet


def test_auto_skips_the_last_node_and_takes_the_least_loaded(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.LAST_FILE).write_text(json.dumps({"alice": "S"}))
            c.nodes["P"]["gate"].placement.last = None
            before = answer_of(await ask(c, "P", "GET"))[1]["next"]
            await ask(c, "P", "POST", {"node": "auto"})
            after = answer_of(await ask(c, "P", "GET"))[1]["next"]
            cleared = answer_of(await ask(c, "P", "POST", {"node": None}))
            return before, after, cleared

    before, after, cleared = run(go())
    assert before == {"node": "S", "reason": mgp.LAST}
    assert after == {"node": "P", "reason": mgp.LEAST_LOADED}
    assert cleared == (200, {"choice": None})


def test_a_chosen_node_that_is_down_is_a_refusal_naming_it(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            c.nodes["S"]["gate"].server.close()
            await c.nodes["S"]["gate"].server.wait_closed()
            await ask(c, "P", "POST", {"node": "S"})
            view = answer_of(await ask(c, "P", "GET"))[1]
            refused = await refused_at(c.nodes["P"], ALICE)
            return view, refused, c.frames("P")

    view, refused, primary = run(go())
    assert view["next"]["refused"] == "chosen_node_unavailable" and "(S)" in view["next"]["message"]
    assert "ragon node remote place --auto" in view["next"]["message"]
    assert status(refused) == 503 and b"chosen_node_unavailable" in body(refused)
    assert primary == []  # never a silent move to another node


def test_a_chosen_node_whose_model_is_down_is_a_refusal_not_busy(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            c.model_up["S"] = False
            await ask(c, "P", "POST", {"node": "S"})
            view = answer_of(await ask(c, "P", "GET"))[1]
            refused = await refused_at(c.nodes["P"], ALICE)
            return view, refused, c.frames("P")

    view, refused, primary = run(go())
    assert view["next"]["refused"] == "chosen_node_unavailable"
    assert "model of the node you chose (S) is not up" in view["next"]["message"]
    assert status(refused) == 503 and b"chosen_node_unavailable" in body(refused)
    assert primary == []  # never a silent move to another node


def test_a_chosen_node_a_run_holds_busy_is_honoured_and_says_busy(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            run_record = {"run": "night", "heartbeat": time.time(), "networks": ["10.9.0.0/16"]}
            (c.nodes["S"]["state"] / "run.json").write_text(json.dumps(run_record))
            await ask(c, "P", "POST", {"node": "S"})
            view = answer_of(await ask(c, "P", "GET"))[1]
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            echoed = await say(reader, writer, b"busy S")
            writer.close()
            return view, head, echoed, c.frames("S")

    view, head, echoed, secondary = run(go())
    assert view["next"] == {"node": "S", "reason": mgp.CHOSEN + mgp.BUSY}
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"busy S")
    assert secondary == [(TEXT, b"busy S")]
    assert "session placed user=alice node=S reason=chosen_busy" in quiet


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
            return answer, c.nodes["P"]["gate"].placement.choices

    answer, choices = run(go())
    assert status(answer) == 403 and b"https_required" in body(answer) and choices == {}


def test_an_unknown_node_and_a_node_the_account_may_not_use_answer_the_same(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_rules(c, {"S": {"reservedUser": "alice"}})
            unknown = answer_of(await ask(c, "P", "POST", {"node": "nope"}, BOB))
            barred = answer_of(await ask(c, "P", "POST", {"node": "S"}, BOB))
            allowed = answer_of(await ask(c, "P", "POST", {"node": "S"}, ALICE))
            bob_view = answer_of(await ask(c, "P", "GET", bearer=BOB))[1]
            return unknown, barred, allowed, bob_view

    unknown, barred, allowed, bob_view = run(go())
    assert unknown == barred and unknown[0] == 404
    assert allowed[0] == 200
    assert [n["node"] for n in bob_view["nodes"]] == ["P"]  # bob never sees S


def test_a_choice_is_per_account(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            await ask(c, "P", "POST", {"node": "S"}, ALICE)
            return answer_of(await ask(c, "P", "GET", bearer=BOB))[1]

    bob_view = run(go())
    assert bob_view["choice"] is None and bob_view["next"]["node"] == "P"


def test_a_choice_expires(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            await ask(c, "P", "POST", {"node": "S"})
            placement = c.nodes["P"]["gate"].placement
            expiry, node = placement.choices["alice"]
            placement.choices["alice"] = (time.time() - 1, node)
            return expiry - time.time(), answer_of(await ask(c, "P", "GET"))[1]

    left, view = run(go())
    assert 0 < left <= mgp.CHOICE_TTL_S and view["choice"] is None


@pytest.mark.parametrize("bearer", [None, "sk-ragon-nobody"])
def test_the_route_needs_the_accounts_own_bearer(tmp_path, bearer):
    async def go():
        async with cluster(tmp_path) as c:
            got = await ask(c, "P", "GET", bearer=bearer)
            post = await ask(c, "P", "POST", {"node": "S"}, bearer)
            return got, post, c.nodes["P"]["gate"].placement.choices

    got, post, choices = run(go())
    assert status(got) == 401 and status(post) == 401 and choices == {}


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


def test_the_choice_table_is_bounded(tmp_path, monkeypatch):
    monkeypatch.setattr(mgp, "TABLE_LIMIT", 1)
    config = mgp.Config("P", mgp.PRIMARY)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.set_choice(config, "alice", "P")[0] == 200
    assert placement.set_choice(config, "alice", "auto")[0] == 200  # a replacement fits
    assert placement.set_choice(config, "bob", "P")[0] == 503
