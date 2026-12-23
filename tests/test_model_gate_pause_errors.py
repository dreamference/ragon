"""Error and edge paths of the paused-node registry that tests/test_model_gate_pause.py leaves out."""

import json
import os

import pytest

from dreamference.vllm_server import model_gate_pause as mgp

INIT = {"clientInfo": {"name": "t", "version": "1"}}


def held_entry(**over):
    entry = {
        "token": "t1",
        "account": "u",
        "conn": "c1",
        "node": "B",
        "method": "turn/start",
        "params": {"threadId": "b1"},
        "size": 20,
    }
    return {**entry, **over}


def body(**over):
    base = {"version": 1, "nodes": {}, "rows": [], "held": [], "clients": {}}
    return {**base, **over}


def test_the_state_goes_to_the_runtime_folder_when_it_is_a_real_directory(tmp_path):
    (tmp_path / mgp.RUNTIME_DIR).mkdir()
    registry = mgp.PauseRegistry(str(tmp_path))
    registry.pause("B", 1.0, "down")
    assert (tmp_path / mgp.RUNTIME_DIR / mgp.FILE_NAME).exists()
    assert not (tmp_path / mgp.FILE_NAME).exists()


def test_a_symlinked_runtime_folder_is_not_used(tmp_path):
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    state = tmp_path / "state"
    state.mkdir()
    try:
        (state / mgp.RUNTIME_DIR).symlink_to(elsewhere, target_is_directory=True)
    except OSError:
        pytest.skip("no symlinks here")
    registry = mgp.PauseRegistry(str(state))
    registry.pause("B", 1.0, "down")
    assert (state / mgp.FILE_NAME).exists()
    assert not list(elsewhere.iterdir())


def test_a_failed_write_keeps_the_state_in_memory_and_notes_it(tmp_path, monkeypatch):
    registry = mgp.PauseRegistry(str(tmp_path))

    def refuse(*args, **kwargs):
        raise OSError("disk full")

    monkeypatch.setattr(os, "open", refuse)
    assert registry.pause("B", 5.0, "down") == 5.0
    assert registry.since("B") == 5.0
    assert "not written" in registry.problem and "disk full" in registry.problem
    assert not list(tmp_path.glob(".paused.json.*"))
    monkeypatch.undo()
    registry.clear("B")  # the next write works and clears the note
    assert registry.problem is None


@pytest.mark.parametrize(
    "text",
    [
        "{not json",
        "[]",
        json.dumps(body(version=2)),
        json.dumps({"version": 1}),
        json.dumps(body(held=[held_entry(params="steer")])),
        json.dumps(body(held=[held_entry(size="20")])),
        json.dumps(body(held=[held_entry(size=True)])),
        json.dumps(body(held=[held_entry(token=7)])),
    ],
)
def test_a_file_of_the_wrong_shape_or_version_is_set_aside(tmp_path, text):
    path = tmp_path / mgp.FILE_NAME
    path.write_text(text)
    registry = mgp.PauseRegistry(str(tmp_path))
    assert registry.paused() == frozenset() and registry.held == []
    assert "not usable" in registry.problem
    assert not path.exists()
    assert len(list(tmp_path.glob(f"{mgp.FILE_NAME}.bad-*"))) == 1


def test_a_good_file_from_an_earlier_run_is_loaded_whole(tmp_path):
    good = body(
        nodes={"B": {"since": 3, "reason": "down"}},
        rows=[{"account": "u", "node": "B", "query": "q", "items": [{"id": "t1"}]}],
        held=[held_entry()],
        clients={"c1": INIT},
    )
    (tmp_path / mgp.FILE_NAME).write_text(json.dumps(good))
    registry = mgp.PauseRegistry(str(tmp_path))
    assert registry.problem is None
    assert registry.since("B") == 3.0
    assert registry.rows_of("u", "B", "q") == [{"id": "t1"}]
    assert registry.initialize_of("c1") == INIT
    assert registry.orphans("u") == [("c1", "B")]  # no live connection owns it


def test_the_query_cap_drops_the_oldest_key(monkeypatch):
    monkeypatch.setattr(mgp, "MAX_QUERIES", 2)
    registry = mgp.PauseRegistry(None)
    for query in ("q1", "q2", "q3"):
        registry.remember("u", "B", query, ([{"id": query}], True))
    assert registry.rows_of("u", "B", "q1") == []
    assert registry.rows_of("u", "B", "q3") == [{"id": "q3"}]


def test_the_row_cap_keeps_the_newest_rows(monkeypatch):
    monkeypatch.setattr(mgp, "MAX_ROWS", 3)
    registry = mgp.PauseRegistry(None)
    registry.remember("u", "B", "q", ([{"id": "a"}, {"id": "b"}], True))
    registry.remember("u", "B", "q", ([{"id": "c"}, {"id": "d"}], False))
    assert [r["id"] for r in registry.rows_of("u", "B", "q")] == ["c", "d", "a"]


def test_rows_of_a_node_that_is_not_paused_are_not_in_the_file(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    registry.pause("B", 1.0, "down")
    registry.remember("u", "B", "q", ([{"id": "t"}], True))
    registry.remember("u", "A", "q", ([{"id": "x"}], True))
    registry.save()
    saved = json.loads((tmp_path / mgp.FILE_NAME).read_text())
    assert [row["node"] for row in saved["rows"]] == ["B"]


def test_a_take_of_an_unknown_token_changes_nothing(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    token = registry.hold(("u", "c1"), ("B", "turn/start", {"threadId": "b1"}), INIT)
    assert registry.take("nope") is None
    assert [e["token"] for e in registry.held] == [token]
