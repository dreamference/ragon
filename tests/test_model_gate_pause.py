"""The primary's paused-node registry (owner ruling S25, row 4 of the router lane).

Pure file and memory checks of `PauseRegistry`; the router's use of it is tested in
tests/test_model_gate_router.py. Without the change the module does not exist, so each test
fails on the parent commit.
"""

import json
import stat
import sys

from dreamference.vllm_server import model_gate_pause as mgp

INIT = {"clientInfo": {"name": "t", "version": "1"}}


def steer(text):
    return {"threadId": "b1", "input": text}


def test_a_pause_has_one_since_for_every_client_and_clears_when_the_node_answers(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    assert registry.pause("B", 100.0, "unreachable") == 100.0
    assert registry.pause("B", 200.0, "unreachable") == 100.0  # a later client gets the first
    assert registry.paused() == frozenset({"B"})
    assert registry.since("B") == 100.0
    assert mgp.PauseRegistry(str(tmp_path)).since("B") == 100.0
    registry.clear("B")
    assert registry.since("B") is None
    assert mgp.PauseRegistry(str(tmp_path)).paused() == frozenset()


def test_the_file_is_private_and_a_restart_keeps_the_pause_rows_and_held_input(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    registry.remember("u", "B", "q", ([{"id": "b1"}, {"id": "b2"}], True))
    registry.pause("B", 100.0, "unreachable")
    first = registry.hold(("u", "c1"), ("B", "turn/steer", steer("first")), INIT)
    second = registry.hold(("u", "c1"), ("B", "turn/steer", steer("second")), INIT)
    assert first and second and first != second
    path = tmp_path / mgp.FILE_NAME
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert stat.S_IMODE(path.stat().st_mode) == 0o600
    again = mgp.PauseRegistry(str(tmp_path))
    assert again.since("B") == 100.0
    assert again.rows_of("u", "B", "q") == [{"id": "b1"}, {"id": "b2"}]
    assert again.rows_of("v", "B", "q") == []  # another account never sees them
    assert [e["params"]["input"] for e in again.waiting("c1", "B")] == ["first", "second"]
    assert again.initialize_of("c1") == INIT
    # After a restart no connection is live: the input waits for its own account only.
    assert again.orphans("u") == [("c1", "B")]
    assert again.orphans("v") == []


def test_rows_of_a_live_node_are_not_written(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    registry.remember("u", "A", "q", ([{"id": "a1"}], True))
    registry.pause("B", 100.0, "unreachable")
    written = json.loads((tmp_path / mgp.FILE_NAME).read_text())
    assert written["rows"] == []
    assert registry.rows_of("u", "A", "q") == [{"id": "a1"}]


def test_rows_are_merged_by_id_and_a_whole_list_replaces_them():
    registry = mgp.PauseRegistry(None)
    registry.remember("u", "B", "q", ([{"id": "b1"}, {"id": "b2", "v": 1}], False))
    registry.remember("u", "B", "q", ([{"id": "b2", "v": 2}, {"id": "b3"}], False))
    assert registry.rows_of("u", "B", "q") == [{"id": "b2", "v": 2}, {"id": "b3"}, {"id": "b1"}]
    registry.remember("u", "B", "q", ([{"id": "b3"}], True))
    assert registry.rows_of("u", "B", "q") == [{"id": "b3"}]
    registry.remember("u", "B", "l", (["b1"], False))
    registry.remember("u", "B", "l", (["b2", "b1"], False))
    assert registry.rows_of("u", "B", "l") == ["b2", "b1"]


def test_a_delivery_takes_the_entry_off_the_disk_before_it_is_sent_and_a_failure_puts_it_back(
    tmp_path,
):
    registry = mgp.PauseRegistry(str(tmp_path))
    first = registry.hold(("u", "c1"), ("B", "turn/steer", steer("first")), INIT)
    registry.hold(("u", "c1"), ("B", "turn/steer", steer("second")), INIT)
    entry = registry.take(first)
    assert entry["params"]["input"] == "first"
    on_disk = mgp.PauseRegistry(str(tmp_path))
    assert [e["params"]["input"] for e in on_disk.waiting("c1", "B")] == ["second"]
    registry.put_back(entry)
    assert [e["params"]["input"] for e in registry.waiting("c1", "B")] == ["first", "second"]
    assert registry.take("no-such-token") is None


def test_held_input_is_bounded_per_account_and_in_total(tmp_path, monkeypatch):
    monkeypatch.setattr(mgp, "MAX_ACCOUNT_BYTES", 120)
    monkeypatch.setattr(mgp, "MAX_HELD_BYTES", 200)
    registry = mgp.PauseRegistry(str(tmp_path))
    big = {"threadId": "b1", "input": "x" * 60}
    assert registry.hold(("u", "c1"), ("B", "turn/start", big), INIT)
    assert registry.hold(("u", "c1"), ("B", "turn/start", big), INIT) is None  # account full
    assert registry.hold(("v", "c2"), ("B", "turn/start", big), INIT)
    assert registry.hold(("w", "c3"), ("B", "turn/start", big), INIT) is None  # total full


def test_a_live_connection_owns_its_input_and_leaves_it_behind_when_it_goes(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    registry.attach("c1")
    registry.hold(("u", "c1"), ("B", "turn/steer", steer("kept")), INIT)
    assert registry.orphans("u") == []
    assert registry.detach("c1") is True
    assert registry.orphans("u") == [("c1", "B")]
    registry.attach("c2")
    assert registry.detach("c2") is False


def test_a_connection_handshake_is_kept_only_while_it_has_input(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    token = registry.hold(("u", "c1"), ("B", "turn/steer", steer("one")), INIT)
    registry.take(token)
    assert registry.initialize_of("c1") is None
    assert json.loads((tmp_path / mgp.FILE_NAME).read_text())["clients"] == {}


def test_an_unusable_file_is_set_aside_and_the_registry_starts_empty(tmp_path):
    path = tmp_path / mgp.FILE_NAME
    path.write_text('{"version": 1, "nodes": {"B": {"since": "soon"}}}')
    registry = mgp.PauseRegistry(str(tmp_path))
    assert registry.paused() == frozenset()
    assert "not usable" in registry.problem
    assert not path.exists()
    assert len(list(tmp_path.glob(f"{mgp.FILE_NAME}.bad-*"))) == 1
    registry.pause("B", 1.0, "unreachable")  # and it works on
    assert mgp.PauseRegistry(str(tmp_path)).since("B") == 1.0


def test_a_registry_without_a_directory_keeps_everything_in_memory():
    registry = mgp.PauseRegistry(None)
    registry.pause("B", 5.0, "unreachable")
    assert registry.hold(("u", "c1"), ("B", "turn/steer", steer("x")), INIT)
    assert registry.since("B") == 5.0
    assert registry.problem is None


def test_a_put_back_last_entry_keeps_its_connections_handshake_across_a_restart(tmp_path):
    registry = mgp.PauseRegistry(str(tmp_path))
    token = registry.hold(("u", "c1"), ("B", "turn/steer", steer("only")), INIT)
    entry = registry.take(token)  # the connection's last entry: nothing else holds its handshake
    registry.put_back(entry)  # the send failed
    restarted = mgp.PauseRegistry(str(tmp_path))
    assert [e["params"]["input"] for e in restarted.waiting("c1", "B")] == ["only"]
    assert restarted.initialize_of("c1") == INIT  # a courier can still replay it
    assert "init" not in restarted.held[0]
